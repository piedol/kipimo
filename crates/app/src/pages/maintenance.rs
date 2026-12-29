//! Maintenance: tasks for when something isn't working right, and what keeps the processor
//! busy right now.

use std::cell::RefCell;
use std::collections::HashMap;
use std::time::Duration;

use kipimo_startup::AdminError;
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_app_kit::{NSButton, NSView};
use objc2_foundation::NSRect;

use crate::busy::{self, Program};
use crate::i18n::{tr, trf, trn};
use crate::list::{Badge, Icon, List, ListEvent, Row};
use crate::maintenance::{self, Task};
use crate::page::{self, Footer, Header, Priority, post};
use crate::tools_window::ToolPage;
use crate::util::ns;
use crate::widgets::{self, Targets, Tint};
use crate::{engine_text, format};

pub struct Page;

impl ToolPage for Page {
    fn view(&mut self, mtm: MainThreadMarker, frame: NSRect) -> Retained<NSView> {
        build(mtm, frame)
    }

    fn shown(&mut self) {
        look();
    }

    fn closed(&mut self) {
        STATE.with(|s| s.borrow_mut().take());
    }
}

enum Msg {
    Look,
    Looked(u64, Look),
    List(ListEvent),
    Act,
    Ran(u64, Task, Result<(), AdminError>),
}

/// What the page shows besides the tasks.
#[derive(Default)]
struct Look {
    snapshots: usize,
    busy: Vec<(Program, f32)>,
}

/// Below this share of one core, nothing is worth quitting.
const WORTH_SHOWING: f32 = 10.0;
const SHOWN: usize = 6;

#[derive(Clone)]
enum Item {
    Task(Task),
    Program(Program),
}

struct State {
    ticket: u64,
    header: Header,
    footer: Footer,
    list: List,
    look_button: Retained<NSButton>,
    act_button: Retained<NSButton>,
    _targets: Targets,
    /// The look going on; 0 for none.
    looking: u64,
    running: Option<Task>,
    done: HashMap<Task, Result<(), String>>,
    look: Option<Look>,
    /// What each row stands for.
    items: Vec<Option<Item>>,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

fn build(mtm: MainThreadMarker, frame: NSRect) -> Retained<NSView> {
    let (w, h) = (frame.size.width, frame.size.height);
    let root = page::root(mtm, frame);
    let mut targets = Targets::default();
    let mut header = Header::new(
        mtm,
        &root,
        w,
        &tr("Maintenance"),
        &tr("For when something isn't working right. None of it needs doing regularly."),
    );
    let look_button = header.button(mtm, &root, &tr("Check Again"), &mut targets, || {
        post(handle, Msg::Look)
    });
    let list = List::new(mtm, page::body(w, h, 0.0), 40.0, |e| {
        post(handle, Msg::List(e))
    });
    list.set_commands(|key| match item(key) {
        Some(item) => vec![(verb(&item), 0)],
        None => Vec::new(),
    });
    list.add_to(&root);
    let mut footer = Footer::new(mtm, &root, w, h);
    let titles = [tr("Run"), tr("Quit…")];
    let act_button =
        footer.button_for_titles(mtm, &root, &titles, &mut targets, || post(handle, Msg::Act));
    STATE.with(|s| {
        *s.borrow_mut() = Some(State {
            ticket: super::next_generation(),
            header,
            footer,
            list,
            look_button,
            act_button,
            _targets: targets,
            looking: 0,
            running: None,
            done: HashMap::new(),
            look: None,
            items: Vec::new(),
        })
    });
    refresh();
    root
}

/// `maintenance/<row>` selects.
#[cfg(dev)]
pub fn demo(arg: &str) {
    if let Ok(k) = arg.parse() {
        with(|st| st.list.select_key(k));
    }
}

/// A task is running: quitting now would hide how it went.
pub fn running() -> bool {
    with(|st| st.running.is_some()) == Some(true)
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    STATE.with(|s| s.borrow_mut().as_mut().map(f))
}

fn handle(msg: Msg) {
    match msg {
        Msg::Look => look(),
        Msg::Looked(ticket, look) => {
            with(|st| {
                if st.looking == ticket {
                    st.looking = 0;
                    st.look = Some(look);
                }
            });
            refresh();
        }
        Msg::List(ListEvent::Select(_)) => selection_changed(),
        Msg::List(ListEvent::Menu(k, _) | ListEvent::DoubleClick(k)) => {
            with(|st| st.list.select_key(k));
            act();
        }
        Msg::List(ListEvent::Toggle(_) | ListEvent::Disclose(_)) => {}
        Msg::Act => act(),
        Msg::Ran(ticket, task, r) => {
            with(|st| {
                if st.ticket != ticket {
                    return;
                }
                st.running = None;
                st.header.busy(false, "");
                match r {
                    Ok(()) => drop(st.done.insert(task, Ok(()))),
                    Err(AdminError::Failed(e)) => {
                        st.done.insert(task, Err(engine_text::text(&e)));
                    }
                    // The user closed the password prompt.
                    Err(AdminError::Cancelled) => {}
                }
            });
            refresh();
            look();
        }
    }
}

/// A look that was going on no longer counts: a task may have changed things meanwhile.
fn look() {
    let ticket = with(|st| {
        st.looking = super::next_generation();
        st.looking
    });
    let Some(ticket) = ticket else {
        return;
    };
    refresh();
    page::spawn(
        Priority::User,
        || Look {
            snapshots: maintenance::snapshots(),
            busy: busy::busiest(Duration::from_secs(3)),
        },
        move |r| post(handle, Msg::Looked(ticket, r.unwrap_or_default())),
    );
}

fn item(key: usize) -> Option<Item> {
    with(|st| st.items.get(key).cloned().flatten()).flatten()
}

fn selected() -> Option<Item> {
    item(with(|st| st.list.selection().first().copied()).flatten()?)
}

fn verb(item: &Item) -> String {
    match item {
        Item::Task(_) => tr("Run"),
        Item::Program(_) => tr("Quit…"),
    }
}

fn act() {
    match selected() {
        Some(Item::Task(task)) => run(task),
        // Then look again, once it had time to finish.
        Some(Item::Program(program)) if program.ask_to_quit() => {
            crate::util::main_after(1.0, look);
        }
        _ => {}
    }
}

fn run(task: Task) {
    // These two take something away for a while, or for good.
    let detail = match task {
        Task::Spotlight => tr(
            "macOS reads every file again, which can take an hour or more and keeps the Mac busy. Until then, search finds only part of your files.",
        ),
        Task::Snapshots => tr(
            "They hold earlier versions of files from the last day. Once removed, they can't be brought back. Backups on other disks stay.",
        ),
        _ => String::new(),
    };
    if !detail.is_empty() && !page::confirm(&format!("{}?", task.title()), &detail, &tr("Run")) {
        return;
    }
    let ticket = with(|st| {
        if st.running.is_some() {
            return None;
        }
        st.running = Some(task);
        st.done.remove(&task);
        st.header.busy(true, &tr("Working…"));
        Some(st.ticket)
    });
    let Some(ticket) = ticket.flatten() else {
        return;
    };
    refresh();
    page::spawn(
        Priority::User,
        move || task.run(),
        move |r| {
            let r = r.unwrap_or_else(|e| Err(AdminError::Failed(e)));
            post(handle, Msg::Ran(ticket, task, r));
        },
    );
}

fn rows(st: &State) -> (Vec<Row>, Vec<Option<Item>>) {
    let (mut rows, mut items) = (Vec::new(), Vec::new());
    rows.push(Row::header(0, tr("Tasks")));
    items.push(None);
    for task in Task::ALL {
        let mut r = Row::new(rows.len(), task.title());
        r.icon = Some(Icon::Symbol(task.symbol(), Tint::Secondary));
        r.subtitle = task.when();
        if task.needs_password() {
            let badge = Badge::new(tr("Asks for your password"), Tint::Secondary);
            r.badges.push(badge);
        }
        match st.done.get(&task) {
            Some(Ok(())) => r.badges.push(Badge::new(tr("Done"), Tint::Green)),
            Some(Err(e)) => {
                r.badges.push(Badge::new(tr("Failed"), Tint::Red));
                r.subtitle = e.clone();
            }
            None => {}
        }
        if let (Task::Snapshots, Some(look)) = (task, &st.look) {
            let n = look.snapshots as u64;
            r.value = match n {
                0 => tr("No snapshots"),
                _ => trn(n, "{n} snapshot", "{n} snapshots"),
            };
            r.dim = n == 0;
        }
        rows.push(r);
        items.push((!rows[rows.len() - 1].dim).then_some(Item::Task(task)));
    }
    rows.push(Row::header(rows.len(), tr("Using the processor now")));
    items.push(None);
    let busy = st.look.iter().flat_map(|l| &l.busy);
    let busy = busy.filter(|(_, percent)| *percent >= WORTH_SHOWING);
    for (program, percent) in busy.take(SHOWN) {
        let mut r = Row::new(rows.len(), program.name.clone());
        r.icon = Some(match &program.app {
            Some(app) => Icon::File(app.clone()),
            None => Icon::Symbol("terminal", Tint::Secondary),
        });
        r.subtitle = match &program.app {
            Some(app) => page::tilde(app),
            None => tr("A program without a window"),
        };
        r.value = trf(
            "{percent}% of a core",
            &[("percent", &format::percent(*percent))],
        );
        rows.push(r);
        items.push(Some(Item::Program(program.clone())));
    }
    if matches!(items.last(), Some(None)) {
        let mut r = Row::new(
            rows.len(),
            match st.look {
                Some(_) => tr("Nothing much"),
                None => tr("Checking…"),
            },
        );
        r.dim = true;
        rows.push(r);
        items.push(None);
    }
    (rows, items)
}

fn refresh() {
    // The rows move as programs come and go.
    let before = selected();
    with(|st| {
        let (rows, items) = rows(st);
        st.items = items;
        st.list.set_rows(rows);
        let same = |i: &Option<Item>| match (i, &before) {
            (Some(Item::Task(a)), Some(Item::Task(b))) => a == b,
            (Some(Item::Program(a)), Some(Item::Program(b))) => {
                (&a.app, &a.name) == (&b.app, &b.name)
            }
            _ => false,
        };
        let key = st.items.iter().position(same);
        st.list.select_keys(key.as_slice());
        st.look_button.setEnabled(st.looking == 0);
    });
    selection_changed();
}

fn selection_changed() {
    let item = selected();
    with(|st| {
        if let Some(item) = &item {
            st.act_button.setTitle(&ns(&verb(item)));
        }
        let idle = st.running.is_none();
        st.act_button
            .setEnabled(matches!(item, Some(Item::Program(_))) || (item.is_some() && idle));
        let text = match item {
            None => tr("Pick a task to run, or an app to quit."),
            Some(_) => String::new(),
        };
        widgets::set_text(&st.footer.text, &text);
    });
}
