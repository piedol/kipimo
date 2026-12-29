//! Apps that keep the processor working. The background check feeds this once a minute and
//! finds those that have kept a core busy for long, out of sight; the recommendation offers to
//! quit them. Maintenance shows what is busy right now.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use objc2_app_kit::{NSApplicationActivationPolicy, NSRunningApplication, NSWorkspace};
use objc2_foundation::NSArray;

use kipimo_core::enclosing_app;
use kipimo_sys::cpu::{self, LongRunners, ProcessSampler};

use crate::i18n::{tr, trf};
use crate::recommend::Busy;
use crate::review::Helper;
use crate::{page, ui, util};

/// Long enough that a build, an export or an index has usually finished.
const LONG: Duration = Duration::from_secs(45 * 60);

/// An app, or a program that isn't part of one.
#[derive(Clone, Debug, PartialEq)]
pub struct Program {
    /// Its busiest process.
    pid: i32,
    pub app: Option<PathBuf>,
    pub name: String,
}

#[derive(Clone)]
struct Found {
    program: Program,
    time: Duration,
}

static RUNNERS: Mutex<Option<LongRunners>> = Mutex::new(None);
static FOUND: Mutex<Option<Found>> = Mutex::new(None);

/// The app in front (main thread), whose work the user is waiting for.
pub fn front_app() -> Option<PathBuf> {
    let app = NSWorkspace::sharedWorkspace().frontmostApplication()?;
    Some(PathBuf::from(app.bundleURL()?.path()?.to_string()))
}

/// Look again (any thread). `front` is the app the user is in.
pub fn check(front: Option<&Path>) {
    let mut runners = RUNNERS.lock().unwrap();
    let Some(runners) = runners.as_mut() else {
        *runners = Some(LongRunners::new());
        return;
    };
    // The check also runs whenever a drive comes or goes. Over a moment, a busy process can look
    // idle, which would end its streak.
    if runners.sampled().elapsed() < Duration::from_secs(30) {
        return;
    }
    let ignored = |pid: i32| match cpu::pid_path(pid) {
        Some(p) => is_system(&p) || (front.is_some() && enclosing_app(&p).as_deref() == front),
        None => true,
    };
    let found = runners
        .update(ignored)
        .into_iter()
        .find(|(_, time)| *time >= LONG)
        .and_then(|(pid, time)| {
            let program = program(pid)?;
            Some(Found { program, time })
        });
    *FOUND.lock().unwrap() = found;
}

pub fn current() -> Option<Busy> {
    FOUND.lock().unwrap().as_ref().map(|f| Busy {
        name: f.program.name.clone(),
        minutes: (f.time.as_secs() / 60) as u32,
    })
}

/// macOS's own services: they work on their own schedule, and quitting them only restarts them.
fn is_system(path: &Path) -> bool {
    [
        "/System",
        "/usr/libexec",
        "/usr/sbin",
        "/sbin",
        "/Library/Apple",
    ]
    .iter()
    .any(|p| path.starts_with(p))
}

/// What to call it: the app's name, or a plain program's whole file name ("python3.12").
fn name(path: &Path, app: Option<&Path>) -> Option<String> {
    let name = match app {
        Some(app) => app.file_stem(),
        None => path.file_name(),
    };
    Some(name?.to_string_lossy().into_owned())
}

fn program(pid: i32) -> Option<Program> {
    let path = cpu::pid_path(pid)?;
    let app = enclosing_app(&path);
    let name = name(&path, app.as_deref())?;
    Some(Program { pid, app, name })
}

/// Offer to quit the app found, as its own Quit command would.
pub fn ask_to_quit() {
    let Some(f) = FOUND.lock().unwrap().clone() else {
        return;
    };
    ui::activate();
    if f.program.ask_to_quit() {
        *FOUND.lock().unwrap() = None;
        util::main_after(1.0, crate::app::refresh_attention);
    }
}

/// What the user could quit that uses the processor most over the next `time` (blocking), with
/// the percentage of one core it uses.
pub fn busiest(time: Duration) -> Vec<(Program, f32)> {
    let mut sampler = ProcessSampler::new();
    std::thread::sleep(time);
    let mut out: Vec<(Program, f32)> = Vec::new();
    for p in sampler.top(100) {
        let system = cpu::pid_path(p.pid).is_none_or(|path| is_system(&path));
        // SAFETY: signal 0 only asks whether a signal could be sent.
        if system || unsafe { libc::kill(p.pid, 0) } != 0 {
            continue;
        }
        let Some(program) = program(p.pid) else {
            continue;
        };
        // An app's helpers count towards the app.
        let same = |q: &&mut (Program, f32)| q.0.app.is_some() && q.0.app == program.app;
        match out.iter_mut().find(same) {
            Some(app) => app.1 += p.percent,
            None => out.push((program, p.percent)),
        }
    }
    out.sort_by(|a, b| b.1.total_cmp(&a.1));
    out
}

impl Program {
    /// Quits it if the user says so.
    pub fn ask_to_quit(&self) -> bool {
        let sure = page::confirm(
            &trf("Quit {app}?", &[("app", &self.name)]),
            &tr("Work it hasn't saved may be lost."),
            &tr("Quit"),
        );
        if sure {
            self.quit();
        }
        sure
    }

    fn quit(&self) {
        let mut asked = false;
        if let Some(app) = &self.app {
            for a in running_from(app) {
                asked |= a.terminate();
            }
        }
        // Not an app with a Quit command. The process may have ended while we asked, and its
        // number may belong to another by now.
        let same = cpu::pid_path(self.pid).is_some_and(|p| match &self.app {
            Some(app) => p.starts_with(app),
            None => name(&p, None).as_ref() == Some(&self.name),
        });
        if !asked && same {
            // SAFETY: a plain signal, the polite one that lets the process clean up.
            unsafe { libc::kill(self.pid, libc::SIGTERM) };
        }
    }
}

/// Quit these apps as their own Quit command would, and give them up to `wait` to finish; then
/// run `done` on the main thread. One that stops to ask about unsaved work stays open.
pub fn quit_all(bundles: &[PathBuf], wait: Duration, done: impl FnOnce() + Send + 'static) {
    let apps: Vec<_> = bundles.iter().flat_map(|b| running_from(b)).collect();
    let mut pids: Vec<i32> = apps.iter().map(|a| a.processIdentifier()).collect();
    for a in &apps {
        a.terminate();
    }
    util::background(move || {
        let end = std::time::Instant::now() + wait;
        while !pids.is_empty() && std::time::Instant::now() < end {
            std::thread::sleep(Duration::from_millis(200));
            pids.retain(|p| cpu::pid_path(*p).is_some());
        }
        util::main_async(done);
    });
}

/// What [`quit_and_wait`] did.
pub struct Stopped {
    /// Nothing runs from the bundle any more.
    pub gone: bool,
    /// Opening the app brings back what ran: it was open itself, or launchd ran a helper of it
    /// that didn't come from a plist.
    pub reopen: bool,
    /// The launch agents of the helpers it stopped: off until the next login, or
    /// [`kipimo_startup::start_user_job`].
    pub jobs: Vec<PathBuf>,
}

/// Quit the app in this bundle as its own Quit command would, then stop the helpers that outlive
/// it. Blocks until that is done. An app that stops to ask about unsaved work stays open, and
/// its helpers with it.
pub fn quit_and_wait(bundle: &Path) -> Stopped {
    let wait = |seconds, busy: &dyn Fn() -> bool| {
        let end = std::time::Instant::now() + Duration::from_secs(seconds);
        while busy() && std::time::Instant::now() < end {
            std::thread::sleep(Duration::from_millis(200));
        }
        !busy()
    };
    let app = running_from(bundle);
    let pids: Vec<i32> = app.iter().map(|a| a.processIdentifier()).collect();
    let mut from_launchd = Helper::running_in(bundle);
    from_launchd.retain(|h| h.job.is_some());
    for a in &app {
        a.terminate();
    }
    let mut stopped = Stopped {
        gone: false,
        reopen: !app.is_empty(),
        jobs: Vec::new(),
    };
    let mut stop = |helpers: Vec<Helper>| {
        for job in helpers.iter().filter_map(|h| h.job.as_deref()) {
            match kipimo_startup::user_job_plist(job) {
                Some(plist) => stopped.jobs.push(plist),
                None => stopped.reopen = true,
            }
        }
        Helper::stop(&helpers);
    };
    if !wait(30, &|| pids.iter().any(|p| cpu::pid_path(*p).is_some())) {
        return stopped;
    }
    // launchd would start these again, the app itself among them.
    stop(from_launchd);
    // Most other helpers follow their app by themselves.
    if !wait(2, &|| is_running(bundle)) {
        stop(Helper::running_in(bundle));
    }
    stopped.gone = wait(5, &|| is_running(bundle));
    stopped
}

/// Whether any process runs from inside the bundle.
pub fn is_running(bundle: &Path) -> bool {
    use kipimo_clean::RunningApps;
    let real = std::fs::canonicalize(bundle).unwrap_or_else(|_| bundle.to_path_buf());
    let processes = kipimo_clean::SystemRunningApps.processes();
    processes.iter().any(|p| p.executable.starts_with(&real))
}

/// Whether an app the user can quit runs from this bundle (Finder has no Quit command).
pub fn can_quit(bundle: &Path) -> bool {
    running_from(bundle).iter().any(|a| {
        a.activationPolicy() != NSApplicationActivationPolicy::Prohibited
            && a.bundleIdentifier()
                .is_none_or(|id| id.to_string() != "com.apple.finder")
    })
}

fn running_from(bundle: &Path) -> Vec<objc2::rc::Retained<NSRunningApplication>> {
    let all: objc2::rc::Retained<NSArray<NSRunningApplication>> =
        NSWorkspace::sharedWorkspace().runningApplications();
    all.iter()
        .filter(|a| {
            a.bundleURL()
                .and_then(|u| u.path())
                .is_some_and(|p| Path::new(&p.to_string()) == bundle)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn programs_keep_the_dots_in_their_names() {
        let python = Path::new("/opt/homebrew/bin/python3.12");
        assert_eq!(name(python, None).as_deref(), Some("python3.12"));
        let app = Path::new("/Applications/zoom.us.app");
        assert_eq!(name(python, Some(app)).as_deref(), Some("zoom.us"));
    }

    #[test]
    fn system_services_are_left_alone() {
        assert!(is_system(Path::new("/usr/libexec/syspolicyd")));
        assert!(is_system(Path::new(
            "/System/Library/CoreServices/Finder.app"
        )));
        assert!(!is_system(Path::new("/usr/local/bin/node")));
    }

    /// launchd restarts a program that is only asked to end, and accepts no plist from a RAM
    /// disk, so this one is in the home folder.
    #[test]
    #[ignore = "changes launchd's state; macOS may announce a background item"]
    fn a_helper_launchd_keeps_alive_stops_and_starts_again() {
        let dir = kipimo_core::home_dir()
            .unwrap()
            .join("Library/Caches/kipimo-helper-test");
        let bundle = dir.join("Test.app");
        std::fs::create_dir_all(&bundle).unwrap();
        let program = bundle.join("helper");
        let source = dir.join("helper.c");
        std::fs::write(&source, "#include <unistd.h>\nint main(){for(;;)sleep(9);}").unwrap();
        let built = std::process::Command::new("/usr/bin/cc")
            .args([&source, Path::new("-o"), &program])
            .status();
        assert!(built.unwrap().success());
        let label = "top.piedol.kipimo.test.helper";
        let plist = dir.join(format!("{label}.plist"));
        let text = format!(
            r#"<plist version="1.0"><dict><key>Label</key><string>{label}</string><key>Program</key><string>{}</string><key>KeepAlive</key><true/></dict></plist>"#,
            program.display()
        );
        std::fs::write(&plist, text).unwrap();
        kipimo_startup::start_user_job(&plist).unwrap();
        std::thread::sleep(Duration::from_secs(1));
        assert!(is_running(&bundle));

        let stopped = quit_and_wait(&bundle);
        assert!(stopped.gone && !stopped.reopen);
        assert_eq!(stopped.jobs, [plist]);
        std::thread::sleep(Duration::from_secs(11));
        assert!(!is_running(&bundle), "launchd restarted it");

        kipimo_startup::start_user_job(&stopped.jobs[0]).unwrap();
        std::thread::sleep(Duration::from_secs(1));
        assert!(is_running(&bundle));
        kipimo_startup::stop_user_job(label).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
