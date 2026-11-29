//! Bringing back what an earlier run left in the middle (README: *Updating*, *Resuming an
//! interrupted operation*).
//!
//! Asked to close (`--quit`, an update), this copy writes down its windows — every tab's
//! location, the tab in front and the selected entry — under its own process id below the
//! per-user state folder ([`failbrauwser::state`]). A start that asks to resume (`--resume`,
//! which an update passes) opens those windows again and goes on with the copy jobs whose
//! journals the closed copy left; a plain start opens what it always opened, clears the
//! window records nobody resumed, and offers the leftover jobs in a question instead of
//! going on with them unasked. A record or a journal that does not match the disk any more
//! is reported and dropped, never obeyed.

use super::app::AppCtx;
use super::window::Window;
use failbrauwser::location::Location;
use failbrauwser::ops::copy::Mode;
use failbrauwser::ops::journal::{self, Journal};
use failbrauwser::osprim;
use failbrauwser::state::{self, TabRecord, WindowRecord};
use gtk::prelude::*;
use gtk::{gio, glib};
use std::cell::Cell;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

/// How long a start that resumes waits for a copy that is still closing: the ask is bounded.
pub const CLOSE_WAIT: Duration = Duration::from_secs(10);

thread_local! {
    /// The leftover jobs are offered once per run, at its first window.
    static OFFERED: Cell<bool> = const { Cell::new(false) };
}

/// What a tab shows, as the location bar would read it back: a search is kept as its folder.
fn location_text(l: &Location) -> String {
    match l {
        Location::Search(s) => s.root.display().to_string(),
        other => other.display(),
    }
}

/// The record of every window this copy shows (file choosers serving another program are
/// that program's, not ours to bring back).
pub fn windows_of(actx: &AppCtx) -> Vec<WindowRecord> {
    actx.windows()
        .iter()
        .filter(|w| w.chooser.borrow().is_none())
        .map(|w| {
            let panes = w.panes();
            let front = w.notebook.current_page().map(|i| i as usize).unwrap_or(0).min(panes.len().saturating_sub(1));
            let tabs = panes.iter().map(|p| TabRecord { location: location_text(&p.location()), selected: p.selected_items().first().map(|i| i.os_name().to_string_lossy().into_owned()) }).collect();
            WindowRecord { tabs, front }
        })
        .filter(|r| !r.tabs.is_empty())
        .collect()
}

/// Writes this copy's window record before it closes; the jobs it runs keep their journals.
pub fn write_record(actx: &AppCtx) {
    if let Err(e) = state::write_record(&state::sessions_dir(), std::process::id(), &windows_of(actx)) {
        eprintln!("failbrauwser: cannot write down the open windows: {e}");
    }
}

/// Removes this copy's own record (an update that did not happen after all).
#[cfg(windows)]
pub fn drop_record() {
    let _ = std::fs::remove_file(state::sessions_dir().join(std::process::id().to_string()));
}

/// A plain start: the records of copies that closed and were never resumed are leftovers.
pub fn clear_leftover_records() {
    std::thread::spawn(|| {
        let n = state::clear_leftovers(&state::sessions_dir(), std::process::id(), osprim::process_runs);
        if n > 0 {
            eprintln!("failbrauwser: removed {n} window record(s) of earlier runs that no start resumed");
        }
    });
}

/// Where a remembered location opens now: itself, or — for a folder that no longer exists —
/// the nearest folder above it that does, with the words that say so.
fn reachable(text: &str) -> (Location, Option<String>) {
    if let Some(l) = Location::parse(text, failbrauwser::archive::is_browsable_name) {
        return (l, None);
    }
    let path = Path::new(text);
    if path.is_absolute() {
        if let Some(up) = path.ancestors().skip(1).find(|a| a.is_dir()) {
            return (Location::Dir(up.to_path_buf()), Some(format!("{text} is no longer there; its tab shows {} instead.", up.display())));
        }
    }
    (Location::home(), Some(format!("{text} cannot be opened; its tab shows the home folder instead.")))
}

/// Opens one recorded window: its tabs in their order, the front one in front, each tab's
/// entry selected once the folder has been read.
fn open_recorded(actx: &AppCtx, rec: &WindowRecord, problems: &mut Vec<String>) -> Rc<Window> {
    let mut locations = Vec::new();
    let mut selections = Vec::new();
    for t in &rec.tabs {
        let (loc, note) = reachable(&t.location);
        selections.push(if note.is_none() { t.selected.clone() } else { None });
        problems.extend(note);
        locations.push(loc);
    }
    let w = actx.open_window(locations);
    w.notebook.set_current_page(Some(rec.front as u32));
    for (pane, selected) in w.panes().iter().zip(selections) {
        if let Some(name) = selected {
            pane.select_when_present(vec![name.into()]);
        }
    }
    w
}

/// A start that asks to resume: the windows of the copies that closed come back (`extra`
/// opens beside them; with nothing to bring back it opens as a plain start would), and the
/// jobs they left go on by themselves.
pub fn resume(actx: &Rc<AppCtx>, extra: Vec<Location>) {
    // The records are waited for off the UI thread; the application must not end meanwhile.
    let hold = actx.app.hold();
    let weak = Rc::downgrade(actx);
    glib::spawn_future_local(async move {
        let own = std::process::id();
        let taken = gio::spawn_blocking(move || state::take_records(&state::sessions_dir(), own, osprim::process_runs, CLOSE_WAIT)).await.unwrap_or_default();
        let Some(actx) = weak.upgrade() else { return };
        let mut opened = Vec::new();
        let mut problems = Vec::new();
        for (pid, record) in taken {
            match record {
                Ok(windows) => opened.extend(windows.iter().map(|r| open_recorded(&actx, r, &mut problems))),
                Err(why) => problems.push(format!("The windows of the copy with process id {pid} cannot come back: {why}.")),
            }
        }
        if !extra.is_empty() || opened.is_empty() {
            opened.push(actx.open_window(extra));
        }
        let first = opened[0].clone();
        if !problems.is_empty() {
            tell(&first, gtk::MessageType::Warning, "Not everything came back where it was", &problems.join("\n"));
        }
        look_for_jobs(&first, true);
        drop(hold);
    });
}

/// A plain start's first window: the jobs an earlier run left in the middle are offered.
pub fn offer_leftover_jobs(w: &Rc<Window>) {
    if !OFFERED.with(|o| o.replace(true)) {
        look_for_jobs(w, false);
    }
}

/// What looking at one leftover journal came to.
enum Found {
    /// Matches the disk; the job can go on.
    Ready(Journal),
    /// Does not; why, in words. Its journal is gone already.
    Refused(String),
}

/// Takes over every journal whose process no longer runs and holds it against the disk.
fn leftover_jobs() -> Vec<Found> {
    let own = std::process::id();
    let mut found = Vec::new();
    for p in journal::leftovers(&journal::folder(), own, osprim::process_runs) {
        let Ok(mine) = journal::claim(&p, own) else { continue }; // another start took it
        match Journal::open(&mine) {
            Err(e) => {
                let _ = std::fs::remove_file(&mine);
                found.push(Found::Refused(format!("A job record that cannot be read was dropped ({e}).")));
            }
            Ok(j) => match j.check() {
                Ok(()) => found.push(Found::Ready(j)),
                Err(why) => {
                    let _ = j.delete();
                    found.push(Found::Refused(format!("{}: {why} Nothing was touched.", describe(&j))));
                }
            },
        }
    }
    found
}

/// "Copying 3 items to “Backup”".
fn describe(j: &Journal) -> String {
    let verb = if j.mode() == Mode::Move { "Moving" } else { "Copying" };
    let n = j.sources().len();
    let what = if n == 1 { j.sources()[0].file_name().map(|s| format!("“{}”", s.to_string_lossy())).unwrap_or_else(|| "1 item".into()) } else { format!("{n} items") };
    let to = j.dest().file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| j.dest().display().to_string());
    format!("{verb} {what} to “{to}”")
}

/// Looks for leftover jobs off the UI thread; `go_on` resumes them at once (a start that
/// asked to resume), otherwise each is offered.
fn look_for_jobs(w: &Rc<Window>, go_on: bool) {
    let weak = Rc::downgrade(w);
    glib::spawn_future_local(async move {
        let found = gio::spawn_blocking(leftover_jobs).await.unwrap_or_default();
        let Some(w) = weak.upgrade() else { return };
        let mut refused = Vec::new();
        for f in found {
            match f {
                Found::Ready(j) if go_on || super::selftest::active() => go_on_with(&w, j),
                Found::Ready(j) => offer(&w, j),
                Found::Refused(why) => refused.push(why),
            }
        }
        if !refused.is_empty() {
            tell(&w, gtk::MessageType::Warning, "An interrupted job cannot go on", &refused.join("\n"));
        }
    });
}

/// Starts the job again from its journal, in the progress window like any other.
fn go_on_with(w: &Window, j: Journal) {
    let (sources, dest, mode) = (j.sources().to_vec(), j.dest().to_path_buf(), j.mode());
    super::fileops::start_local_transfer(w, sources, dest, mode, Some(Arc::new(j)), || {});
}

/// Asks whether to go on with a job a run that ended left in the middle.
fn offer(w: &Rc<Window>, j: Journal) {
    let done = j.done_count();
    let d = gtk::MessageDialog::new(Some(&w.win), gtk::DialogFlags::DESTROY_WITH_PARENT, gtk::MessageType::Question, gtk::ButtonsType::None, "Continue an interrupted job?");
    let finished = match done {
        0 => String::new(),
        1 => " One file was finished and is not copied again.".to_string(),
        n => format!(" {n} files were finished and are not copied again."),
    };
    d.set_secondary_text(Some(&format!("{} stopped when failBrauwser closed before it was done.{finished} Continue where it stopped?", describe(&j))));
    d.add_button("_Discard", gtk::ResponseType::Reject);
    d.add_button("_Later", gtk::ResponseType::Cancel);
    d.add_button("_Continue", gtk::ResponseType::Accept);
    d.set_default_response(gtk::ResponseType::Accept);
    let weak = Rc::downgrade(w);
    let job = std::cell::RefCell::new(Some(j));
    d.connect_response(move |d, resp| {
        let Some(j) = job.borrow_mut().take() else { return };
        match resp {
            gtk::ResponseType::Accept => {
                if let Some(w) = weak.upgrade() {
                    go_on_with(&w, j);
                }
            }
            // Discarding is the decision: what the job made stays, the record goes.
            gtk::ResponseType::Reject => {
                let _ = j.delete();
            }
            // Later: the record stays for the next start.
            _ => {}
        }
        d.close();
    });
    d.show();
}

fn tell(w: &Window, kind: gtk::MessageType, title: &str, detail: &str) {
    let d = gtk::MessageDialog::new(Some(&w.win), gtk::DialogFlags::DESTROY_WITH_PARENT, kind, gtk::ButtonsType::Close, title);
    d.set_secondary_text(Some(detail));
    d.connect_response(|d, _| d.close());
    d.show();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_that_is_gone_opens_at_the_nearest_one_above_it_and_says_so() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("kept")).unwrap();
        let gone = dir.path().join("kept/removed/deeper");
        let (loc, note) = reachable(&gone.display().to_string());
        assert_eq!(loc, Location::Dir(dir.path().join("kept")));
        assert!(note.is_some_and(|n| n.contains("no longer there")));
        let (loc, note) = reachable(&dir.path().join("kept").display().to_string());
        assert_eq!(loc, Location::Dir(dir.path().join("kept")));
        assert!(note.is_none());
        assert_eq!(reachable("drives:///"), (Location::Drives, None));
    }
}
