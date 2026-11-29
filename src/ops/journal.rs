//! The running record of one transfer, so a restarted instance can pick the job up.
//!
//! One line per event, appended and flushed **while the job runs**: finished files and
//! the conflict decisions the user already made. A crash loses at most the one file that
//! was mid-write — the resume copies that one again whole and never trusts the half of it
//! that the disk happens to hold. A journal this run cannot read (foreign bytes, a header
//! that names no job) is an error the caller takes as "start plain", never a crash.
//!
//! Besides the plan the log holds a [`Stamp`] of the destination folder and of every source
//! as the job found them, and each finished file carries the stamp of its source: a resume
//! first holds those against the disk ([`Journal::check`]) and goes on only where the disk
//! still says what the log was told (README: *Resuming an interrupted operation*).

use super::copy::Mode;
use super::job::Answer;
use std::collections::HashMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const MAGIC: &str = "fbj1";

/// The most a log may hold before it is taken for something that lies about itself: a
/// line per file is a few hundred bytes, so this is well beyond a million files.
pub const MAX_BYTES: u64 = 256 << 20;

/// What a file or folder looked like when the job met it: its size and modification time,
/// and the file id of its filesystem (the inode on Unix, the NTFS file id on Windows) that
/// tells "the same file" from "another file under the same name". A folder is matched by
/// its id alone, since writing into it moves its time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stamp {
    pub dir: bool,
    pub size: u64,
    pub mtime: (i64, i64),
    pub id: u64,
}

impl Stamp {
    /// The stamp of `path` as `meta` (read without following a last link) shows it.
    pub fn of(path: &Path, meta: &fs::Metadata) -> Stamp {
        let dir = meta.is_dir();
        Stamp { dir, size: if dir { 0 } else { meta.len() }, mtime: crate::osprim::times(meta).1, id: crate::osprim::identity(path, meta).id as u64 }
    }

    /// The stamp of `path` on the disk now, if it is there.
    pub fn read(path: &Path) -> Option<Stamp> {
        fs::symlink_metadata(path).ok().map(|m| Stamp::of(path, &m))
    }

    /// Whether `now` is still this file: the same id, and for a file the same size and time.
    pub fn same_file(&self, now: &Stamp) -> bool {
        self.dir == now.dir && self.id == now.id && (self.dir || (self.size == now.size && self.mtime == now.mtime))
    }

    /// Whether `now` is the copy the job wrote from this source: a file of the same size with
    /// its time (to the two seconds a FAT drive keeps), or a folder.
    pub fn same_copy(&self, now: &Stamp) -> bool {
        self.dir == now.dir && (self.dir || (self.size == now.size && (self.mtime.0 - now.mtime.0).abs() <= 2))
    }

    fn fields(&self) -> String {
        format!("{}\t{}\t{}\t{}\t{}", if self.dir { "d" } else { "f" }, self.size, self.mtime.0, self.mtime.1, self.id)
    }

    fn parse(f: &[&str]) -> Option<Stamp> {
        let [kind, size, secs, nanos, id] = f else { return None };
        let dir = match *kind {
            "d" => true,
            "f" => false,
            _ => return None,
        };
        Some(Stamp { dir, size: size.parse().ok()?, mtime: (secs.parse().ok()?, nanos.parse().ok()?), id: id.parse().ok()? })
    }
}

/// One finished file: where it came from and, when the log knew it, its source's stamp.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Done {
    pub src: PathBuf,
    pub dst: PathBuf,
    pub stamp: Option<Stamp>,
}

#[derive(Debug, Default)]
struct Finished {
    by_dst: HashMap<PathBuf, Done>,
    by_src: HashMap<PathBuf, PathBuf>,
}

impl Finished {
    fn insert(&mut self, d: Done) {
        self.by_src.insert(d.src.clone(), d.dst.clone());
        self.by_dst.insert(d.dst.clone(), d);
    }
}

/// The append log of one job plus what it has already finished and decided, held beside
/// the log so the workers' skip checks are a hash lookup and not a re-read.
#[derive(Debug)]
pub struct Journal {
    path: PathBuf,
    sources: Vec<PathBuf>,
    dest: PathBuf,
    mode: Mode,
    log: Mutex<fs::File>,
    done: Mutex<Finished>,
    decided: Mutex<HashMap<PathBuf, Answer>>,
    /// Where each top-level source went (its name, or the free name a conflict gave it).
    tops: Mutex<HashMap<PathBuf, PathBuf>>,
    /// The destination folder and the sources as the job found them.
    stamps: HashMap<PathBuf, Stamp>,
    /// Read back from an earlier run rather than started by this one.
    resumed: bool,
}

impl Journal {
    /// Starts the log of a fresh job at `path` (the naming convention stays with the caller),
    /// with the stamps of the destination folder and of every source as they are now.
    pub fn create(path: &Path, sources: &[PathBuf], dest: &Path, mode: Mode) -> io::Result<Journal> {
        if sources.is_empty() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "a journaled job needs at least one source"));
        }
        if !fields_are_one_line(dest) || !sources.iter().all(|s| fields_are_one_line(s)) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "a name holding a tab or a line break cannot be journaled"));
        }
        let file = fs::OpenOptions::new().write(true).create_new(true).open(path)?;
        let mut stamps = HashMap::new();
        let mut text = format!("{MAGIC}\t{}\t{}", mode_word(mode), dest.display());
        for src in sources {
            text.push('\t');
            text.push_str(&src.display().to_string());
        }
        text.push('\n');
        for p in std::iter::once(dest).chain(sources.iter().map(PathBuf::as_path)) {
            if let Some(st) = Stamp::read(p) {
                text.push_str(&format!("stamp\t{}\t{}\n", p.display(), st.fields()));
                stamps.insert(p.to_path_buf(), st);
            }
        }
        let journal = Journal {
            path: path.to_path_buf(),
            sources: sources.to_vec(),
            dest: dest.to_path_buf(),
            mode,
            log: Mutex::new(file),
            done: Mutex::new(Finished::default()),
            decided: Mutex::new(HashMap::new()),
            tops: Mutex::new(HashMap::new()),
            stamps,
            resumed: false,
        };
        {
            let mut log = journal.log.lock().unwrap();
            log.write_all(text.as_bytes())?;
            log.flush()?;
        }
        Ok(journal)
    }

    /// Reads an existing log back for a resume. A header that is not ours — foreign bytes,
    /// an unknown mode, a job with no destination or no source — is an `Err` the caller
    /// answers with the plain start. Entry lines it cannot make sense of are dropped, and
    /// so is a final line that never finished being written: it never happened.
    ///
    /// The log is read under the bounds of anything this run did not write: larger than
    /// [`MAX_BYTES`], or naming a file outside its own destination and sources, it is an `Err`
    /// as well — a log that lies about itself resumes nothing.
    pub fn open(path: &Path) -> io::Result<Journal> {
        if fs::metadata(path)?.len() > MAX_BYTES {
            return Err(invalid("the journal is larger than any job this program writes"));
        }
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
        let mut done = Finished::default();
        let mut decided = HashMap::new();
        let mut tops = HashMap::new();
        let mut stamps = HashMap::new();
        // A source is one of the job's sources or lies below one; a destination lies below the folder.
        let from_job = |src: &Path| sources.iter().any(|s| src.starts_with(s));
        let into_job = |dst: &Path| dst.starts_with(&dest) && dst != dest;
        let lie = || invalid("the journal names a file outside its own job");
        for line in segments.iter().skip(1) {
            let fields: Vec<&str> = line.split('\t').collect();
            match fields.as_slice() {
                ["done", src, dst, rest @ ..] if rest.is_empty() || rest.len() == 5 => {
                    let (src, dst) = (PathBuf::from(src), PathBuf::from(dst));
                    if !from_job(&src) || !into_job(&dst) {
                        return Err(lie());
                    }
                    let stamp = Stamp::parse(rest);
                    if rest.is_empty() || stamp.is_some() {
                        done.insert(Done { src, dst, stamp });
                    }
                }
                ["decide", src, dst, word @ ("replace" | "skip" | "keep-both")] => {
                    if !from_job(Path::new(src)) || !into_job(Path::new(dst)) {
                        return Err(lie());
                    }
                    let answer = match *word {
                        "replace" => Answer::Replace,
                        "skip" => Answer::Skip,
                        _ => Answer::KeepBoth,
                    };
                    decided.insert(PathBuf::from(dst), answer);
                }
                ["top", src, dst] => {
                    let src = PathBuf::from(src);
                    if !sources.contains(&src) || !into_job(Path::new(dst)) {
                        return Err(lie());
                    }
                    tops.insert(src, PathBuf::from(dst));
                }
                ["stamp", p, rest @ ..] => {
                    let p = PathBuf::from(p);
                    if p != dest && !sources.contains(&p) {
                        return Err(lie());
                    }
                    if let Some(st) = Stamp::parse(rest) {
                        stamps.insert(p, st);
                    }
                }
                _ => {}
            }
        }
        let log = fs::OpenOptions::new().append(true).open(path)?;
        Ok(Journal { path: path.to_path_buf(), sources, dest, mode, log: Mutex::new(log), done: Mutex::new(done), decided: Mutex::new(decided), tops: Mutex::new(tops), stamps, resumed: true })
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

    /// Read back from an earlier run (a resume), not started by this one.
    pub fn is_resumed(&self) -> bool {
        self.resumed
    }

    /// The destination of a file this log says is completely copied.
    pub fn is_done(&self, dst: &Path) -> bool {
        self.done.lock().unwrap().by_dst.contains_key(dst)
    }

    /// Where the finished file from `src` went.
    pub fn done_from(&self, src: &Path) -> Option<PathBuf> {
        self.done.lock().unwrap().by_src.get(src).cloned()
    }

    pub fn done_count(&self) -> usize {
        self.done.lock().unwrap().by_dst.len()
    }

    /// The stamp the log holds of the destination folder or of a source.
    pub fn stamp(&self, p: &Path) -> Option<Stamp> {
        self.stamps.get(p).copied()
    }

    /// Where an earlier run of this job put the top-level item `src`: the place it wrote down
    /// when it planned the item, or else the place its finished files say.
    pub fn top_destination(&self, src: &Path) -> Option<PathBuf> {
        if let Some(d) = self.tops.lock().unwrap().get(src) {
            return Some(d.clone());
        }
        let done = self.done.lock().unwrap();
        if let Some(d) = done.by_src.get(src) {
            return Some(d.clone());
        }
        done.by_dst.values().find_map(|d| {
            let below = d.src.strip_prefix(src).ok()?.components().count();
            d.dst.ancestors().nth(below).map(Path::to_path_buf)
        })
    }

    /// Where the top-level item `src` is going, once its conflict is settled.
    pub fn append_top(&self, src: &Path, dst: &Path) {
        if self.tops.lock().unwrap().get(src).map(PathBuf::as_path) == Some(dst) {
            return;
        }
        if fields_are_one_line(src) && fields_are_one_line(dst) {
            self.write_line(&format!("top\t{}\t{}", src.display(), dst.display()));
        }
        self.tops.lock().unwrap().insert(src.to_path_buf(), dst.to_path_buf());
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
        self.append_finished(src, dst, None);
    }

    /// One finished file with its source's stamp as the job read it, which a resume holds
    /// against the disk before it trusts this line.
    pub fn append_finished(&self, src: &Path, dst: &Path, stamp: Option<Stamp>) {
        if fields_are_one_line(src) && fields_are_one_line(dst) {
            match &stamp {
                Some(st) => self.write_line(&format!("done\t{}\t{}\t{}", src.display(), dst.display(), st.fields())),
                None => self.write_line(&format!("done\t{}\t{}", src.display(), dst.display())),
            }
        }
        self.done.lock().unwrap().insert(Done { src: src.to_path_buf(), dst: dst.to_path_buf(), stamp });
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

    /// Holds the log against the disk before a resume trusts it: the destination still the
    /// folder it was going into, every source still there as the same file (a move's source
    /// may be gone once the log says it went over), and every finished file still the one
    /// the log describes — its source unchanged where a copy keeps it, its copy standing where
    /// it was written. `Err` says in words what no longer matches; nothing is touched either way.
    pub fn check(&self) -> Result<(), String> {
        match (self.stamp(&self.dest), Stamp::read(&self.dest)) {
            (_, None) => return Err(format!("The destination folder {} is gone.", self.dest.display())),
            (_, Some(now)) if !now.dir => return Err(format!("{} is no longer a folder.", self.dest.display())),
            (Some(then), Some(now)) if then.id != now.id => return Err(format!("{} is another folder now than the one the job was writing into.", self.dest.display())),
            _ => {}
        }
        let done = self.done.lock().unwrap();
        for src in &self.sources {
            let gone_over = || self.mode == Mode::Move && done.by_src.keys().any(|s| s.starts_with(src));
            match (self.stamp(src), Stamp::read(src)) {
                (_, None) if gone_over() => {}
                (_, None) => return Err(format!("{} is gone.", src.display())),
                (Some(then), Some(now)) if then.id != now.id || then.dir != now.dir => {
                    return Err(format!("{} is another file now than the one the job was copying.", src.display()));
                }
                (Some(then), Some(now)) if !then.same_file(&now) => return Err(format!("{} was changed since the job started.", src.display())),
                _ => {}
            }
        }
        for d in done.by_dst.values() {
            let Some(then) = d.stamp else { continue };
            if self.mode == Mode::Copy {
                match Stamp::read(&d.src) {
                    None => return Err(format!("{} is gone since it was copied.", d.src.display())),
                    Some(now) if !then.same_file(&now) => return Err(format!("{} was changed or replaced since it was copied.", d.src.display())),
                    _ => {}
                }
            }
            match Stamp::read(&d.dst) {
                None => return Err(format!("{}, finished before the break, is gone.", d.dst.display())),
                Some(now) if !then.same_copy(&now) => return Err(format!("{} is not the file the job wrote there.", d.dst.display())),
                _ => {}
            }
        }
        Ok(())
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

/// The folder the journals live in: `failbrauwser/jobs` below the per-user state folder.
pub fn folder() -> PathBuf {
    crate::state::dir().join("jobs")
}

/// A fresh journal's name in `dir`, the process id first: whoever finds it can tell whether
/// the job still runs. Time and a counter keep two jobs of one process apart.
pub fn new_path(dir: &Path) -> PathBuf {
    static SEQ: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    dir.join(format!("{}-{nanos}-{seq}.fbj", std::process::id()))
}

/// The process a journal's name says it belongs to, and the rest of the name.
fn owner(path: &Path) -> Option<(u32, String)> {
    let name = path.file_name()?.to_str()?.strip_suffix(".fbj")?;
    let (pid, rest) = name.split_once('-')?;
    Some((pid.parse().ok()?, rest.to_string()))
}

/// The journals in `dir` whose process no longer runs (as `runs` tells), oldest first: the
/// jobs an instance that was closed, killed or crashed left in the middle.
pub fn leftovers(dir: &Path, own: u32, runs: impl Fn(u32) -> bool) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else { return Vec::new() };
    let mut found: Vec<(std::time::SystemTime, PathBuf)> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| owner(p).is_some_and(|(pid, _)| pid != own && !runs(pid)))
        .map(|p| (fs::metadata(&p).and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH), p))
        .collect();
    found.sort();
    found.into_iter().map(|(_, p)| p).collect()
}

/// Takes a leftover journal over before anything reads it: renamed to `own`'s process id, so
/// two starts at once never work through one record — the later rename finds nothing there.
pub fn claim(path: &Path, own: u32) -> io::Result<PathBuf> {
    let (_, rest) = owner(path).ok_or_else(|| invalid("not a journal's name"))?;
    let to = path.with_file_name(format!("{own}-{rest}.fbj"));
    fs::rename(path, &to)?;
    Ok(to)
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
        assert!(!j.is_resumed());
        j.append_done(&sources[0], &dest.join("src a"));
        j.append_decide(&sources[1], &dest.join("src b"), Answer::KeepBoth);
        assert_eq!(j.done_count(), 1);
        drop(j);

        let j = Journal::open(&path).unwrap();
        assert!(j.is_resumed());
        assert_eq!(j.sources(), sources);
        assert_eq!(j.dest(), dest);
        assert_eq!(j.mode(), Mode::Move);
        assert!(j.is_done(&dest.join("src a")));
        assert_eq!(j.done_from(&sources[0]), Some(dest.join("src a")));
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
    fn a_journal_naming_files_outside_its_job_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("job.fbj");
        // A finished file that would sit outside the destination: the log lies about itself.
        fs::write(&path, "fbj1\tcopy\t/dst\t/src\ndone\t/src/a\t/etc/passwd\n").unwrap();
        assert!(Journal::open(&path).is_err());
        // A decision about a source the job never had.
        fs::write(&path, "fbj1\tcopy\t/dst\t/src\ndecide\t/home/x\t/dst/x\treplace\n").unwrap();
        assert!(Journal::open(&path).is_err());
        // A stamp of something that is neither the destination nor a source.
        fs::write(&path, "fbj1\tcopy\t/dst\t/src\nstamp\t/other\tf\t1\t2\t3\t4\n").unwrap();
        assert!(Journal::open(&path).is_err());
        // The same lines about the job's own files are fine.
        fs::write(&path, "fbj1\tcopy\t/dst\t/src\ndone\t/src/a\t/dst/src/a\tf\t1\t2\t3\t4\nstamp\t/dst\td\t0\t0\t0\t9\n").unwrap();
        let j = Journal::open(&path).unwrap();
        assert_eq!(j.stamp(Path::new("/dst")).map(|s| s.id), Some(9));
        assert!(j.is_done(Path::new("/dst/src/a")));
    }

    #[test]
    fn a_top_level_item_goes_back_to_where_it_went() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("job.fbj");
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        let dest = dir.path().join("dest");
        let j = Journal::create(&path, &[a.clone(), b.clone()], &dest, Mode::Copy).unwrap();
        j.append_top(&a, &dest.join("a (2)"));
        j.append_done(&b.join("x/y.txt"), &dest.join("b (copy)/x/y.txt"));
        drop(j);
        let j = Journal::open(&path).unwrap();
        assert_eq!(j.top_destination(&a), Some(dest.join("a (2)")));
        assert_eq!(j.top_destination(&b), Some(dest.join("b (copy)")), "read off a finished file below it");
        assert_eq!(j.top_destination(&dir.path().join("c")), None);
    }

    #[test]
    fn a_cancel_answer_is_never_written_because_resume_starts_anew() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("job.fbj");
        let j = Journal::create(&path, &[dir.path().join("s")], &dir.path().join("d"), Mode::Copy).unwrap();
        j.append_decide(&dir.path().join("s"), &dir.path().join("d").join("s"), Answer::Cancel);
        assert_eq!(j.decided(&dir.path().join("d").join("s")), None);
        assert_eq!(fs::read_to_string(&path).unwrap().lines().count(), 1, "only the header (neither path exists, so no stamp)");
    }

    /// A copy job of `src/a.txt` into `dest`, with `a.txt` recorded as finished.
    fn copied_job(dir: &Path, mode: Mode) -> (PathBuf, PathBuf, PathBuf) {
        let src = dir.join("src");
        fs::create_dir(&src).unwrap();
        fs::write(src.join("a.txt"), "alpha").unwrap();
        let dest = dir.join("dest");
        fs::create_dir(&dest).unwrap();
        let path = dir.join("job.fbj");
        let j = Journal::create(&path, std::slice::from_ref(&src), &dest, mode).unwrap();
        fs::create_dir(dest.join("src")).unwrap();
        fs::copy(src.join("a.txt"), dest.join("src/a.txt")).unwrap();
        let m = fs::metadata(src.join("a.txt")).unwrap();
        crate::osprim::set_times(&dest.join("src/a.txt"), crate::osprim::times(&m).0, crate::osprim::times(&m).1, true);
        j.append_finished(&src.join("a.txt"), &dest.join("src/a.txt"), Stamp::read(&src.join("a.txt")));
        (path, src, dest)
    }

    #[test]
    fn a_journal_that_still_matches_the_disk_passes_its_check() {
        let dir = tempfile::tempdir().unwrap();
        let (path, _, _) = copied_job(dir.path(), Mode::Copy);
        let j = Journal::open(&path).unwrap();
        assert_eq!(j.check(), Ok(()));
    }

    #[test]
    fn an_edited_source_stops_the_resume_with_its_reason() {
        let dir = tempfile::tempdir().unwrap();
        let (path, src, _) = copied_job(dir.path(), Mode::Copy);
        fs::write(src.join("a.txt"), "alpha, edited later").unwrap();
        let why = Journal::open(&path).unwrap().check().unwrap_err();
        assert!(why.contains("a.txt") && why.contains("changed"), "{why}");
    }

    #[test]
    fn a_destination_folder_that_is_another_one_now_stops_the_resume() {
        let dir = tempfile::tempdir().unwrap();
        let (path, _, dest) = copied_job(dir.path(), Mode::Copy);
        fs::rename(&dest, dir.path().join("elsewhere")).unwrap();
        let why = Journal::open(&path).unwrap().check().unwrap_err();
        assert!(why.contains("gone"), "{why}");
        fs::create_dir(&dest).unwrap(); // the same name, a different folder
        let why = Journal::open(&path).unwrap().check().unwrap_err();
        assert!(why.contains("another folder"), "{why}");
    }

    #[test]
    fn a_finished_copy_that_was_removed_stops_the_resume() {
        let dir = tempfile::tempdir().unwrap();
        let (path, _, dest) = copied_job(dir.path(), Mode::Copy);
        fs::remove_file(dest.join("src/a.txt")).unwrap();
        let why = Journal::open(&path).unwrap().check().unwrap_err();
        assert!(why.contains("before the break"), "{why}");
    }

    #[test]
    fn a_source_replaced_by_another_file_of_the_same_name_stops_the_resume() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("one.txt");
        fs::write(&src, "x").unwrap();
        let dest = dir.path().join("dest");
        fs::create_dir(&dest).unwrap();
        let path = dir.path().join("job.fbj");
        drop(Journal::create(&path, std::slice::from_ref(&src), &dest, Mode::Copy).unwrap());
        let m = fs::metadata(&src).unwrap();
        // Keep a twin of the same size and time under the old name, but as another file.
        fs::write(dir.path().join("twin"), "x").unwrap();
        let keep = dir.path().join("keep");
        fs::rename(&src, &keep).unwrap();
        fs::rename(dir.path().join("twin"), &src).unwrap();
        crate::osprim::set_times(&src, crate::osprim::times(&m).0, crate::osprim::times(&m).1, true);
        let why = Journal::open(&path).unwrap().check().unwrap_err();
        assert!(why.contains("another file"), "{why}");
    }

    #[test]
    fn a_moved_source_that_went_over_whole_is_no_reason_to_stop() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("one.txt");
        fs::write(&src, "x").unwrap();
        let dest = dir.path().join("dest");
        fs::create_dir(&dest).unwrap();
        let path = dir.path().join("job.fbj");
        let j = Journal::create(&path, std::slice::from_ref(&src), &dest, Mode::Move).unwrap();
        let stamp = Stamp::read(&src);
        fs::rename(&src, dest.join("one.txt")).unwrap();
        j.append_finished(&src, &dest.join("one.txt"), stamp);
        drop(j);
        assert_eq!(Journal::open(&path).unwrap().check(), Ok(()));
        // A move whose source vanished without the log saying it went over is another matter.
        let path2 = dir.path().join("job2.fbj");
        fs::write(dir.path().join("two.txt"), "y").unwrap();
        drop(Journal::create(&path2, &[dir.path().join("two.txt")], &dest, Mode::Move).unwrap());
        fs::remove_file(dir.path().join("two.txt")).unwrap();
        assert!(Journal::open(&path2).unwrap().check().unwrap_err().contains("gone"));
    }

    #[test]
    fn only_the_journals_of_processes_that_are_gone_are_leftovers_and_a_claim_takes_one_once() {
        let dir = tempfile::tempdir().unwrap();
        let own = std::process::id();
        for name in ["100-1-0.fbj", "200-2-0.fbj", &format!("{own}-3-0.fbj"), "notes.txt", "x-4-0.fbj"] {
            fs::write(dir.path().join(name), "").unwrap();
        }
        // 200 still runs; 100 does not; our own and the foreign names are never leftovers.
        let left = leftovers(dir.path(), own, |pid| pid == 200);
        assert_eq!(left, vec![dir.path().join("100-1-0.fbj")]);
        let claimed = claim(&left[0], own).unwrap();
        assert_eq!(claimed, dir.path().join(format!("{own}-1-0.fbj")));
        assert!(claim(&left[0], 4242).is_err(), "the second start finds it taken");
        assert!(leftovers(dir.path(), own, |pid| pid == 200).is_empty());
        let fresh = new_path(dir.path());
        assert_eq!(owner(&fresh).map(|(pid, _)| pid), Some(own));
        assert_ne!(fresh, new_path(dir.path()));
    }

    #[test]
    fn an_oversized_journal_is_refused_unread() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("job.fbj");
        let f = fs::File::create(&path).unwrap();
        f.set_len(MAX_BYTES + 1).unwrap();
        assert!(Journal::open(&path).is_err());
    }
}
