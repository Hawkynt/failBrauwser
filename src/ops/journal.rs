//! The running record of one transfer, so a restarted instance can pick the job up.
//!
//! One line per event, appended and flushed **while the job runs**: finished files and
//! the conflict decisions the user already made. A crash loses at most the one file that
//! was mid-write — the resume copies that one again whole and never trusts the half of it
//! that the disk happens to hold. A journal this run cannot read (foreign bytes, a header
//! that names no job) is an error the caller takes as "start plain", never a crash.

use super::copy::Mode;
use super::job::Answer;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const MAGIC: &str = "fbj1";

/// The append log of one job plus what it has already finished and decided, held beside
/// the log so the workers' skip checks are a hash lookup and not a re-read.
#[derive(Debug)]
pub struct Journal {
    path: PathBuf,
    sources: Vec<PathBuf>,
    dest: PathBuf,
    mode: Mode,
    log: Mutex<fs::File>,
    done: Mutex<HashSet<PathBuf>>,
    decided: Mutex<HashMap<PathBuf, Answer>>,
}

impl Journal {
    /// Starts the log of a fresh job at `path` (the naming convention stays with the caller).
    pub fn create(path: &Path, sources: &[PathBuf], dest: &Path, mode: Mode) -> io::Result<Journal> {
        if sources.is_empty() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "a journaled job needs at least one source"));
        }
        let file = fs::OpenOptions::new().write(true).create_new(true).open(path)?;
        let journal = Journal { path: path.to_path_buf(), sources: sources.to_vec(), dest: dest.to_path_buf(), mode, log: Mutex::new(file), done: Mutex::new(HashSet::new()), decided: Mutex::new(HashMap::new()) };
        let mut line = format!("{MAGIC}\t{}\t{}", mode_word(mode), dest.display());
        for src in sources {
            line.push('\t');
            line.push_str(&src.display().to_string());
        }
        writeln!(journal.log.lock().unwrap(), "{line}")?;
        Ok(journal)
    }

    /// Reads an existing log back for a resume. A header that is not ours — foreign bytes,
    /// an unknown mode, a job with no destination or no source — is an `Err` the caller
    /// answers with the plain start. Entry lines it cannot make sense of are dropped, and
    /// so is a final line that never finished being written: it never happened.
    pub fn open(path: &Path) -> io::Result<Journal> {
        let content = fs::read_to_string(path)?;
        let mut segments = content.split('\n').collect::<Vec<_>>();
        if segments.last().is_some_and(|s| !s.is_empty()) {
            segments.pop(); // the crash cut this line off
        }
        let head = *segments.first().ok_or_else(|| invalid("the journal is empty"))?;
        let mut fields = head.split('\t');
        if fields.next() != Some(MAGIC) {
            return Err(invalid("not a failbrauwser job journal"));
        }
        let mode = match fields.next() {
            Some("copy") => Mode::Copy,
            Some("move") => Mode::Move,
            _ => return Err(invalid("the journal names no job this program knows")),
        };
        let dest = match fields.next() {
            Some(d) if !d.is_empty() => PathBuf::from(d),
            _ => return Err(invalid("the journal names no destination")),
        };
        let sources: Vec<PathBuf> = fields.filter(|s| !s.is_empty()).map(PathBuf::from).collect();
        if sources.is_empty() {
            return Err(invalid("the journal names no source"));
        }
        let mut done = HashSet::new();
        let mut decided = HashMap::new();
        for line in &segments[1..] {
            let mut fields = line.split('\t');
            match (fields.next(), fields.next(), fields.next(), fields.next()) {
                (Some("done"), Some(_src), Some(dst), None) => {
                    done.insert(PathBuf::from(dst));
                }
                (Some("decide"), Some(_src), Some(dst), Some(word @ ("replace" | "skip" | "keep-both"))) => {
                    let answer = match word {
                        "replace" => Answer::Replace,
                        "skip" => Answer::Skip,
                        _ => Answer::KeepBoth,
                    };
                    decided.insert(PathBuf::from(dst), answer);
                }
                _ => {}
            }
        }
        let log = fs::OpenOptions::new().append(true).open(path)?;
        Ok(Journal { path: path.to_path_buf(), sources, dest, mode, log: Mutex::new(log), done: Mutex::new(done), decided: Mutex::new(decided) })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn sources(&self) -> &[PathBuf] {
        &self.sources
    }

    pub fn dest(&self) -> &Path {
        &self.dest
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// The destination of a file this log says is completely copied.
    pub fn is_done(&self, dst: &Path) -> bool {
        self.done.lock().unwrap().contains(dst)
    }

    pub fn done_count(&self) -> usize {
        self.done.lock().unwrap().len()
    }

    /// The answer the user already gave for a conflict at `dst`.
    pub fn decided(&self, dst: &Path) -> Option<Answer> {
        self.decided.lock().unwrap().get(dst).copied()
    }

    /// One finished file. A log that cannot be written does not stop the job: at worst a
    /// later resume copies this one file again — which is exactly what the log promises
    /// about the file that was mid-write anyway. A path carrying a tab or a newline would
    /// tear the log's line shape, so it stays in memory only.
    pub fn append_done(&self, src: &Path, dst: &Path) {
        if fields_are_one_line(src) && fields_are_one_line(dst) {
            self.write_line(&format!("done\t{}\t{}", src.display(), dst.display()));
        }
        self.done.lock().unwrap().insert(dst.to_path_buf());
    }

    /// One conflict decision. `Cancel` is never stored: a resume is a job the user asked
    /// for anew, not a replay of quitting.
    pub fn append_decide(&self, src: &Path, dst: &Path, answer: Answer) {
        let word = match answer {
            Answer::Replace => "replace",
            Answer::Skip => "skip",
            Answer::KeepBoth => "keep-both",
            _ => return,
        };
        if fields_are_one_line(src) && fields_are_one_line(dst) {
            self.write_line(&format!("decide\t{}\t{}\t{}", src.display(), dst.display(), word));
        }
        self.decided.lock().unwrap().insert(dst.to_path_buf(), answer);
    }

    /// Removes the log once the job is finished or abandoned.
    pub fn delete(&self) -> io::Result<()> {
        match fs::remove_file(&self.path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            r => r,
        }
    }

    fn write_line(&self, text: &str) {
        let mut log = self.log.lock().unwrap();
        let _ = writeln!(log, "{text}");
        let _ = log.flush();
    }
}

fn mode_word(mode: Mode) -> &'static str {
    match mode {
        Mode::Copy => "copy",
        Mode::Move => "move",
    }
}

fn invalid(why: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, why)
}

/// Would this path tear a tab-separated line? (Tabs are legal in Windows names.)
fn fields_are_one_line(p: &Path) -> bool {
    let s = p.to_string_lossy();
    !s.chars().any(|c| c == '\t' || c == '\n' || c == '\r')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_journal_reads_back_every_entry_the_job_wrote() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("job.fbj");
        let sources = [dir.path().join("src a"), dir.path().join("src b")];
        let dest = dir.path().join("dest");
        let j = Journal::create(&path, &sources, &dest, Mode::Move).unwrap();
        j.append_done(&sources[0], &dest.join("src a"));
        j.append_decide(&sources[1], &dest.join("src b"), Answer::KeepBoth);
        assert_eq!(j.done_count(), 1);
        drop(j);

        let j = Journal::open(&path).unwrap();
        assert_eq!(j.sources(), sources);
        assert_eq!(j.dest(), dest);
        assert_eq!(j.mode(), Mode::Move);
        assert!(j.is_done(&dest.join("src a")));
        assert!(!j.is_done(&dest.join("src b")));
        assert_eq!(j.decided(&dest.join("src b")), Some(Answer::KeepBoth));
        assert_eq!(j.decided(&dest.join("src a")), None);
    }

    #[test]
    fn a_torn_tail_and_foreign_lines_are_dropped_not_fatal() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("job.fbj");
        let sources = [dir.path().join("s")];
        let dest = dir.path().join("d");
        let mut f = fs::File::create(&path).unwrap();
        writeln!(f, "fbj1\tcopy\t{}\t{}", dest.display(), sources[0].display()).unwrap();
        writeln!(f, "done\t{}\t{}", sources[0].display(), dest.join("a").display()).unwrap();
        writeln!(f, "nonsense line from another program").unwrap();
        write!(f, "done\t{}\t{}", sources[0].display(), dest.join("b").display()).unwrap(); // torn: no newline
        drop(f);

        let j = Journal::open(&path).unwrap();
        assert!(j.is_done(&dest.join("a")));
        assert!(!j.is_done(&dest.join("b")), "a line without its newline never happened");
        assert_eq!(j.mode(), Mode::Copy);
        assert_eq!(j.sources(), sources.to_vec());
    }

    #[test]
    fn a_journal_that_names_no_job_is_an_error_the_caller_degrades_on() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("job.fbj");
        fs::write(&path, "not a failbrauwser journal at all\n").unwrap();
        assert!(Journal::open(&path).is_err());
        fs::write(&path, "fbj1\tzork\t/dst\t/src\n").unwrap(); // no such mode
        assert!(Journal::open(&path).is_err());
        fs::write(&path, "fbj1\tcopy\t/dst\n").unwrap(); // a job with no source is no job
        assert!(Journal::open(&path).is_err());
        fs::write(&path, "").unwrap();
        assert!(Journal::open(&path).is_err());
    }

    #[test]
    fn a_cancel_answer_is_never_written_because_resume_starts_anew() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("job.fbj");
        let j = Journal::create(&path, &[dir.path().join("s")], &dir.path().join("d"), Mode::Copy).unwrap();
        j.append_decide(&dir.path().join("s"), &dir.path().join("d").join("s"), Answer::Cancel);
        assert_eq!(j.decided(&dir.path().join("d").join("s")), None);
        assert_eq!(fs::read_to_string(&path).unwrap().lines().count(), 1, "only the header");
    }
}
