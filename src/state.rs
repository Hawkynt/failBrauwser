//! The per-user state folder and the window records kept in it.
//!
//! `failbrauwser` below the user's data folder (`~/.local/share/failbrauwser` on Linux,
//! `%LOCALAPPDATA%\failbrauwser` on Windows) holds what must outlive a process and an update,
//! which only touches the install folder: the journals of copy jobs (`jobs`, see
//! [`crate::ops::journal`]) and the window records of *Updating with more than one copy
//! open* (`sessions\<process id>`): every window a copy showed when it was asked to close,
//! with its tabs, the tab in front and each tab's selected entry, for the next start that
//! asks to resume them (README: *Updating*).
//!
//! A record is read under the same bounds as any file this program did not write: one that
//! is too large, holds a line this program never writes or names a front tab that is not
//! there restores nothing, and the caller reports it.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const MAGIC: &str = "fbs1";
/// No record of ours comes near these: a few hundred bytes per tab.
const MAX_BYTES: u64 = 1 << 20;
const MAX_WINDOWS: usize = 64;
const MAX_TABS: usize = 256;

/// The per-user state folder.
pub fn dir() -> PathBuf {
    gtk::glib::user_data_dir().join("failbrauwser")
}

/// Where the window records live.
pub fn sessions_dir() -> PathBuf {
    dir().join("sessions")
}

/// One tab: its location as the location bar writes it, and the name of its selected entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabRecord {
    pub location: String,
    pub selected: Option<String>,
}

/// One window: its tabs in their order and the one in front.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowRecord {
    pub tabs: Vec<TabRecord>,
    pub front: usize,
}

/// A text a record can carry in one field.
fn one_field(s: &str) -> bool {
    !s.contains(['\t', '\n', '\r'])
}

/// The record's text. A tab whose location or selection cannot be written in one field
/// (a tab or line break in a name) is left out; a window left with no tab is left out too.
pub fn render(windows: &[WindowRecord]) -> String {
    let mut out = format!("{MAGIC}\n");
    for w in windows {
        let tabs: Vec<(usize, &TabRecord)> = w.tabs.iter().enumerate().filter(|(_, t)| one_field(&t.location) && t.selected.as_deref().is_none_or(one_field)).collect();
        if tabs.is_empty() {
            continue;
        }
        let front = tabs.iter().position(|(i, _)| *i == w.front).unwrap_or(0);
        out.push_str(&format!("window\t{front}\n"));
        for (_, t) in tabs {
            out.push_str(&format!("tab\t{}\t{}\n", t.location, t.selected.as_deref().unwrap_or("")));
        }
    }
    out
}

/// Reads a record back; `Err` says why it restores nothing.
pub fn parse(text: &str) -> Result<Vec<WindowRecord>, String> {
    let mut lines = text.lines();
    if lines.next() != Some(MAGIC) {
        return Err("it is not a window record of this program".into());
    }
    let mut windows: Vec<WindowRecord> = Vec::new();
    for line in lines {
        let fields: Vec<&str> = line.split('\t').collect();
        match fields.as_slice() {
            ["window", front] => {
                let front = front.parse().map_err(|_| format!("it names no tab in front: {line}"))?;
                if windows.len() == MAX_WINDOWS {
                    return Err(format!("it names more than {MAX_WINDOWS} windows"));
                }
                windows.push(WindowRecord { tabs: Vec::new(), front });
            }
            ["tab", location, selected] if !location.is_empty() => {
                let w = windows.last_mut().ok_or("it names a tab outside any window")?;
                if w.tabs.len() == MAX_TABS {
                    return Err(format!("it names more than {MAX_TABS} tabs in one window"));
                }
                w.tabs.push(TabRecord { location: location.to_string(), selected: (!selected.is_empty()).then(|| selected.to_string()) });
            }
            _ => return Err(format!("it holds a line this program never writes: {line}")),
        }
    }
    if let Some(w) = windows.iter().find(|w| w.front >= w.tabs.len()) {
        return Err(format!("a window's tab in front ({}) is not one of its {} tabs", w.front, w.tabs.len()));
    }
    Ok(windows)
}

/// Writes the record of process `pid` into `dir`, whole or not at all.
pub fn write_record(dir: &Path, pid: u32, windows: &[WindowRecord]) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(".{pid}.part"));
    fs::write(&tmp, render(windows))?;
    fs::rename(&tmp, dir.join(pid.to_string()))
}

/// The processes that have a record in `dir`.
pub fn record_owners(dir: &Path) -> Vec<u32> {
    let Ok(entries) = fs::read_dir(dir) else { return Vec::new() };
    let mut pids: Vec<u32> = entries.flatten().filter_map(|e| e.file_name().to_str()?.parse().ok()).collect();
    pids.sort_unstable();
    pids
}

/// What a record said, or why it restores nothing.
pub type Taken = (u32, Result<Vec<WindowRecord>, String>);

/// Takes every record in `dir` except `own`'s for a resume, and removes it. A record is
/// written as its process closes, so one whose process still runs (as `runs` tells) is waited
/// for up to `wait` in all; one that is still running then is left where it is, untouched.
/// Each is renamed to a name of `own`'s before it is read, so two starts at once never
/// restore one record twice.
pub fn take_records(dir: &Path, own: u32, runs: impl Fn(u32) -> bool, wait: Duration) -> Vec<Taken> {
    let until = Instant::now() + wait;
    let mut taken = Vec::new();
    for pid in record_owners(dir).into_iter().filter(|p| *p != own) {
        while runs(pid) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(50));
        }
        if runs(pid) {
            continue;
        }
        let at = dir.join(pid.to_string());
        let mine = dir.join(format!(".{own}.taking-{pid}"));
        if fs::rename(&at, &mine).is_err() {
            continue; // another start took it first
        }
        let read = match fs::metadata(&mine) {
            Ok(m) if m.len() > MAX_BYTES => Err("it is larger than any record this program writes".to_string()),
            Ok(_) => fs::read_to_string(&mine).map_err(|e| e.to_string()).and_then(|t| parse(&t)),
            Err(e) => Err(e.to_string()),
        };
        let _ = fs::remove_file(&mine);
        taken.push((pid, read));
    }
    taken
}

/// Removes the records whose process no longer runs: a plain start restores nothing, so what
/// an earlier close wrote down and nobody resumed is a leftover. Returns how many went.
pub fn clear_leftovers(dir: &Path, own: u32, runs: impl Fn(u32) -> bool) -> usize {
    record_owners(dir).into_iter().filter(|p| *p != own && !runs(*p)).filter(|p| fs::remove_file(dir.join(p.to_string())).is_ok()).count()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn two_windows() -> Vec<WindowRecord> {
        vec![
            WindowRecord { tabs: vec![TabRecord { location: "/home/ann".into(), selected: Some("notes.txt".into()) }, TabRecord { location: "drives:///".into(), selected: None }], front: 1 },
            WindowRecord { tabs: vec![TabRecord { location: "/srv/a b/c.zip/inner".into(), selected: None }], front: 0 },
        ]
    }

    #[test]
    fn a_record_reads_back_what_was_written() {
        let w = two_windows();
        assert_eq!(parse(&render(&w)), Ok(w));
        assert_eq!(parse(&render(&[])), Ok(vec![]), "a copy with no window writes an empty record");
    }

    #[test]
    fn a_tab_that_cannot_be_written_in_one_field_is_left_out_and_the_front_follows() {
        let w = vec![WindowRecord { tabs: vec![TabRecord { location: "/odd\tname".into(), selected: None }, TabRecord { location: "/home".into(), selected: None }], front: 1 }];
        let back = parse(&render(&w)).unwrap();
        assert_eq!(back, vec![WindowRecord { tabs: vec![TabRecord { location: "/home".into(), selected: None }], front: 0 }]);
    }

    #[test]
    fn a_record_that_lies_about_itself_restores_nothing() {
        assert!(parse("").is_err());
        assert!(parse("something else\n").is_err());
        assert!(parse("fbs1\ntab\t/home\t\n").is_err(), "a tab outside any window");
        assert!(parse("fbs1\nwindow\t2\ntab\t/home\t\n").is_err(), "the front tab is not there");
        assert!(parse("fbs1\nwindow\t0\n").is_err(), "a window without a tab has no front tab");
        assert!(parse("fbs1\nwindow\t0\ntab\t/home\t\nrm -rf /\n").is_err(), "a line we never write");
        let many: String = std::iter::once("fbs1\n".to_string()).chain((0..=MAX_WINDOWS).map(|_| "window\t0\ntab\t/\t\n".to_string())).collect();
        assert!(parse(&many).is_err());
    }

    #[test]
    fn records_are_taken_once_and_running_owners_are_waited_for_then_left() {
        let dir = tempfile::tempdir().unwrap();
        let own = 1;
        write_record(dir.path(), 10, &two_windows()).unwrap();
        write_record(dir.path(), 20, &[]).unwrap();
        write_record(dir.path(), own, &[]).unwrap();
        fs::write(dir.path().join("30"), "garbage").unwrap();
        // 20 keeps running past the wait: its record stays.
        let started = Instant::now();
        let taken = take_records(dir.path(), own, |pid| pid == 20, Duration::from_millis(200));
        assert!(started.elapsed() >= Duration::from_millis(200), "a running owner is waited for");
        assert_eq!(taken.len(), 2);
        assert_eq!(taken[0], (10, Ok(two_windows())));
        assert_eq!(taken[1].0, 30);
        assert!(taken[1].1.is_err());
        assert_eq!(record_owners(dir.path()), vec![own, 20]);
        assert!(take_records(dir.path(), own, |pid| pid == 20, Duration::ZERO).is_empty(), "nothing is taken twice");
        // Once 20 is gone a plain start clears its record as a leftover; our own stays.
        assert_eq!(clear_leftovers(dir.path(), own, |_| false), 1);
        assert_eq!(record_owners(dir.path()), vec![own]);
    }

    #[test]
    fn this_program_runs_and_a_process_that_ended_does_not() {
        assert!(crate::osprim::process_runs(std::process::id()));
        let mut child = if cfg!(windows) { std::process::Command::new("cmd") } else { std::process::Command::new("true") };
        if cfg!(windows) {
            child.args(["/c", "exit"]);
        }
        // The rule every start of another program answers to: no console window of its own.
        #[cfg(windows)]
        crate::win::console::no_window(&mut child);
        let mut child = child.spawn().unwrap();
        let pid = child.id();
        child.wait().unwrap();
        assert!(!crate::osprim::process_runs(pid), "an ended process is no longer running");
    }

    #[test]
    fn an_oversized_record_is_reported_unread() {
        let dir = tempfile::tempdir().unwrap();
        fs::File::create(dir.path().join("7")).unwrap().set_len(MAX_BYTES + 1).unwrap();
        let taken = take_records(dir.path(), 1, |_| false, Duration::ZERO);
        assert!(taken[0].1.as_ref().is_err_and(|e| e.contains("larger")));
    }
}
