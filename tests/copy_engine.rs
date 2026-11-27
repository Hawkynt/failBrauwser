//! Copy / move / delete behaviour on real directories.
//!
//! The fixtures carry Unix semantics (symlinks, mode bits, nanosecond timestamps);
//! the Windows twins of these scenarios come with the copy-engine milestone.
#![cfg(unix)]

use failbrauwser::ops::copy::{Mode, Options, transfer};
use failbrauwser::ops::job::{Answer, JobCtx, Question, Reply};
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;

fn answer(a: Answer) -> std::sync::Arc<JobCtx> {
    JobCtx::with_answers(move |_| Reply { answer: a, for_all: true })
}

fn opts() -> Options {
    Options { smooth_writes: true, workers: None, verify: false }
}

fn make_tree(root: &Path) {
    fs::create_dir_all(root.join("sub/deep")).unwrap();
    fs::write(root.join("a.txt"), "alpha").unwrap();
    fs::write(root.join("sub/b.bin"), vec![3u8; 3 << 20]).unwrap();
    fs::write(root.join("sub/deep/c"), "").unwrap();
    fs::set_permissions(root.join("a.txt"), fs::Permissions::from_mode(0o751)).unwrap();
    std::os::unix::fs::symlink("../a.txt", root.join("sub/link")).unwrap();
    let t = libc::timespec { tv_sec: 1_600_000_000, tv_nsec: 123_000_000 };
    let c = std::ffi::CString::new(root.join("a.txt").to_str().unwrap()).unwrap();
    unsafe { libc::utimensat(libc::AT_FDCWD, c.as_ptr(), [t, t].as_ptr(), 0) };
}

#[test]
fn copies_tree_with_metadata_and_links() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    make_tree(&src);
    let dest = dir.path().join("dest");
    fs::create_dir(&dest).unwrap();
    let ctx = JobCtx::new();
    let tops = transfer(&ctx, &[src.clone()], &dest, Mode::Copy, &opts()).unwrap();
    assert_eq!(tops, vec![dest.join("src")]);
    let out = dest.join("src");
    assert_eq!(fs::read_to_string(out.join("a.txt")).unwrap(), "alpha");
    assert_eq!(fs::read(out.join("sub/b.bin")).unwrap().len(), 3 << 20);
    assert!(out.join("sub/deep/c").exists());
    let m = fs::metadata(out.join("a.txt")).unwrap();
    assert_eq!(m.mode() & 0o7777, 0o751);
    assert_eq!((m.mtime(), m.mtime_nsec()), (1_600_000_000, 123_000_000));
    assert_eq!(fs::read_link(out.join("sub/link")).unwrap(), Path::new("../a.txt"));
    let snap = ctx.snapshot();
    assert_eq!(snap.bytes_done, snap.bytes_total);
    assert_eq!(snap.files_done, snap.files_total);
    assert!(src.join("a.txt").exists(), "copy keeps the source");
}

#[test]
fn copy_into_same_folder_makes_a_copy_name() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("n.txt"), "1").unwrap();
    let ctx = JobCtx::new();
    transfer(&ctx, &[dir.path().join("n.txt")], dir.path(), Mode::Copy, &opts()).unwrap();
    transfer(&ctx, &[dir.path().join("n.txt")], dir.path(), Mode::Copy, &opts()).unwrap();
    assert!(dir.path().join("n (copy).txt").exists());
    assert!(dir.path().join("n (copy 2).txt").exists());
}

#[test]
fn refuses_to_copy_folder_into_itself() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("x/y")).unwrap();
    let ctx = JobCtx::new();
    transfer(&ctx, &[dir.path().join("x")], &dir.path().join("x/y"), Mode::Copy, &opts()).unwrap();
    assert!(!dir.path().join("x/y/x").exists());
    assert_eq!(ctx.errors().len(), 1);
}

#[test]
fn conflicts_skip_replace_keep_both() {
    for (a, expect_old, expect_extra) in [(Answer::Skip, true, false), (Answer::Replace, false, false), (Answer::KeepBoth, true, true)] {
        let dir = tempfile::tempdir().unwrap();
        let (src, dst) = (dir.path().join("s"), dir.path().join("d"));
        fs::create_dir_all(src.join("f")).unwrap();
        fs::create_dir_all(dst.join("f")).unwrap();
        fs::write(src.join("f/x.txt"), "new").unwrap();
        fs::write(dst.join("f/x.txt"), "old").unwrap();
        fs::write(src.join("f/only-new"), "n").unwrap();
        let ctx = answer(a);
        transfer(&ctx, &[src.join("f")], &dst, Mode::Copy, &opts()).unwrap();
        // Folders merge; the conflicting file follows the answer.
        assert!(dst.join("f/only-new").exists());
        let content = fs::read_to_string(dst.join("f/x.txt")).unwrap();
        assert_eq!(content == "old", expect_old, "{a:?}");
        assert_eq!(dst.join("f/x (2).txt").exists(), expect_extra, "{a:?}");
    }
}

#[test]
fn cancel_on_conflict_stops_and_leaves_no_partial_files() {
    let dir = tempfile::tempdir().unwrap();
    let (src, dst) = (dir.path().join("s"), dir.path().join("d"));
    fs::create_dir_all(&src).unwrap();
    fs::create_dir_all(&dst).unwrap();
    fs::write(src.join("x"), "new").unwrap();
    fs::write(dst.join("x"), "old").unwrap();
    let ctx = answer(Answer::Cancel);
    assert!(transfer(&ctx, &[src.join("x")], &dst, Mode::Copy, &opts()).is_err());
    assert_eq!(fs::read_to_string(dst.join("x")).unwrap(), "old");
}

#[test]
fn move_within_filesystem_renames_and_merges() {
    let dir = tempfile::tempdir().unwrap();
    let (src, dst) = (dir.path().join("s"), dir.path().join("d"));
    make_tree(&src.join("t"));
    fs::create_dir_all(dst.join("t/sub")).unwrap();
    fs::write(dst.join("t/sub/existing"), "e").unwrap();
    let ino = fs::metadata(src.join("t/sub/b.bin")).unwrap().ino();
    let ctx = JobCtx::new();
    transfer(&ctx, &[src.join("t")], &dst, Mode::Move, &opts()).unwrap();
    assert!(!src.join("t").exists());
    assert!(dst.join("t/sub/existing").exists());
    // Same inode: the file was renamed, not copied.
    assert_eq!(fs::metadata(dst.join("t/sub/b.bin")).unwrap().ino(), ino);
}

#[test]
fn move_across_filesystems_copies_then_deletes() {
    let shm = Path::new("/dev/shm");
    if !shm.is_dir() {
        return;
    }
    let from = tempfile::tempdir_in(shm).unwrap();
    let to = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    if fs::metadata(from.path()).unwrap().dev() == fs::metadata(to.path()).unwrap().dev() {
        return;
    }
    make_tree(&from.path().join("t"));
    let ctx = JobCtx::new();
    transfer(&ctx, &[from.path().join("t")], to.path(), Mode::Move, &opts()).unwrap();
    assert!(!from.path().join("t").exists());
    assert_eq!(fs::read_to_string(to.path().join("t/a.txt")).unwrap(), "alpha");
    assert!(fs::symlink_metadata(to.path().join("t/sub/link")).unwrap().file_type().is_symlink());
}

#[test]
fn many_small_files_in_parallel() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("many");
    for d in 0..20 {
        fs::create_dir_all(src.join(format!("d{d}"))).unwrap();
        for f in 0..50 {
            fs::write(src.join(format!("d{d}/f{f}")), format!("{d}-{f}")).unwrap();
        }
    }
    let dest = dir.path().join("out");
    fs::create_dir(&dest).unwrap();
    let ctx = JobCtx::new();
    transfer(&ctx, &[src], &dest, Mode::Copy, &Options { smooth_writes: false, workers: Some(8), verify: false }).unwrap();
    assert_eq!(ctx.snapshot().files_done, 1000);
    assert_eq!(fs::read_to_string(dest.join("many/d7/f42")).unwrap(), "7-42");
}

#[test]
fn unreadable_file_can_be_skipped() {
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("s");
    fs::create_dir(&src).unwrap();
    fs::write(src.join("secret"), "x").unwrap();
    fs::write(src.join("fine"), "y").unwrap();
    fs::set_permissions(src.join("secret"), fs::Permissions::from_mode(0o000)).unwrap();
    let dest = dir.path().join("d");
    fs::create_dir(&dest).unwrap();
    let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let a2 = asked.clone();
    let ctx = JobCtx::with_answers(move |q| {
        a2.lock().unwrap().push(q.clone());
        Reply { answer: Answer::Skip, for_all: false }
    });
    transfer(&ctx, &[src], &dest, Mode::Copy, &opts()).unwrap();
    assert!(dest.join("s/fine").exists());
    assert!(!dest.join("s/secret").exists());
    assert!(matches!(asked.lock().unwrap()[0], Question::Error { .. }));
}

#[test]
fn replace_keeps_old_file_when_new_copy_fails() {
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let (src, dst) = (dir.path().join("s"), dir.path().join("d"));
    fs::create_dir_all(&src).unwrap();
    fs::create_dir_all(&dst).unwrap();
    fs::write(src.join("x"), "new").unwrap();
    fs::write(dst.join("x"), "old").unwrap();
    fs::set_permissions(src.join("x"), fs::Permissions::from_mode(0o000)).unwrap();
    let ctx = JobCtx::with_answers(|q| match q {
        Question::Conflict { .. } => Reply { answer: Answer::Replace, for_all: true },
        _ => Reply { answer: Answer::Skip, for_all: true },
    });
    transfer(&ctx, &[src.join("x")], &dst, Mode::Copy, &opts()).unwrap();
    assert_eq!(fs::read_to_string(dst.join("x")).unwrap(), "old");
    let leftovers: Vec<_> = fs::read_dir(&dst).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(leftovers.len(), 1, "{leftovers:?}");
}

#[test]
fn replace_swaps_in_new_content() {
    let dir = tempfile::tempdir().unwrap();
    let (src, dst) = (dir.path().join("s"), dir.path().join("d"));
    fs::create_dir_all(&src).unwrap();
    fs::create_dir_all(&dst).unwrap();
    fs::write(src.join("x"), "new").unwrap();
    fs::write(dst.join("x"), "old").unwrap();
    transfer(&answer(Answer::Replace), &[src.join("x")], &dst, Mode::Copy, &opts()).unwrap();
    assert_eq!(fs::read_to_string(dst.join("x")).unwrap(), "new");
    assert_eq!(fs::read_dir(&dst).unwrap().count(), 1);
}

#[test]
fn verified_copy_counts_both_passes() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    make_tree(&src);
    let dest = dir.path().join("dest");
    fs::create_dir(&dest).unwrap();
    let ctx = JobCtx::new();
    transfer(&ctx, &[src], &dest, Mode::Copy, &Options { smooth_writes: false, workers: None, verify: true }).unwrap();
    let s = ctx.snapshot();
    assert_eq!(s.bytes_done, s.bytes_total);
    assert_eq!(s.bytes_total, 2 * ((3 << 20) + 5));
    assert!(ctx.errors().is_empty());
}

#[test]
fn verification_finds_differences() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b, c) = (dir.path().join("a"), dir.path().join("b"), dir.path().join("c"));
    fs::write(&a, vec![1u8; 2 << 20]).unwrap();
    fs::write(&b, vec![1u8; 2 << 20]).unwrap();
    let mut bad = vec![1u8; 2 << 20];
    bad[1_500_000] = 2;
    fs::write(&c, bad).unwrap();
    let ctx = JobCtx::new();
    let mut n = 0;
    failbrauwser::ops::copy::verify_copy(&ctx, &a, &b, &mut n).unwrap();
    assert!(failbrauwser::ops::copy::verify_copy(&ctx, &a, &c, &mut n).is_err());
    fs::write(&c, vec![1u8; 10]).unwrap();
    assert!(failbrauwser::ops::copy::verify_copy(&ctx, &a, &c, &mut n).is_err());
}

#[test]
fn paused_copy_waits_and_then_finishes() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("big");
    fs::write(&src, vec![5u8; 64 << 20]).unwrap();
    let dest = dir.path().join("d");
    fs::create_dir(&dest).unwrap();
    let ctx = JobCtx::new();
    ctx.pause();
    let (c2, s2, d2) = (ctx.clone(), src.clone(), dest.clone());
    let t = std::thread::spawn(move || transfer(&c2, &[s2], &d2, Mode::Copy, &opts()));
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert!(ctx.snapshot().bytes_done < 64 << 20, "a paused copy must not finish");
    ctx.resume();
    t.join().unwrap().unwrap();
    assert_eq!(fs::metadata(dest.join("big")).unwrap().len(), 64 << 20);
}

/// The GVfs FUSE folder for a local folder, through GVfs's `localtest` backend, when the
/// session has GVfs with its FUSE daemon.
fn through_gvfs(dir: &Path) -> Option<std::path::PathBuf> {
    let fuse = gtk::glib::user_runtime_dir().join("gvfs");
    let ok = std::process::Command::new("gio").args(["mount", "localtest:///"]).stdin(std::process::Stdio::null()).output().is_ok();
    let p = fuse.join(format!("localtest:{}", dir.display()));
    (ok && p.is_dir()).then_some(p)
}

#[test]
fn copies_onto_gvfs_shares_through_gio() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    make_tree(&src);
    for i in 0..40 {
        fs::write(src.join(format!("sub/many{i}")), vec![i as u8; 70_000]).unwrap();
    }
    fs::create_dir(dir.path().join("dest")).unwrap();
    let Some(dest) = through_gvfs(&dir.path().join("dest")) else {
        eprintln!("GVfs FUSE with the localtest backend not available, skipping");
        return;
    };
    assert!(failbrauwser::ops::copy::is_gvfs_path(&dest));
    let ctx = JobCtx::new();
    transfer(&ctx, &[src.clone()], &dest, Mode::Copy, &opts()).unwrap();
    let out = dir.path().join("dest/src");
    assert_eq!(fs::read_to_string(out.join("a.txt")).unwrap(), "alpha");
    assert_eq!(fs::read(out.join("sub/b.bin")).unwrap(), vec![3u8; 3 << 20]);
    assert_eq!(fs::read(out.join("sub/many39")).unwrap(), vec![39u8; 70_000]);
    assert_eq!(fs::metadata(out.join("a.txt")).unwrap().mtime(), 1_600_000_000);
    assert_eq!(fs::read_link(out.join("sub/link")).unwrap(), Path::new("../a.txt"));
    let s = ctx.snapshot();
    assert_eq!(s.bytes_done, s.bytes_total);
    assert!(ctx.errors().is_empty(), "{:?}", ctx.errors());
}

fn open_fds() -> usize {
    fs::read_dir("/proc/self/fd").unwrap().count()
}

#[test]
fn copying_many_files_onto_gvfs_shares_keeps_no_descriptors_open() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    fs::create_dir(&src).unwrap();
    for i in 0..300 {
        fs::write(src.join(format!("f{i}")), "x").unwrap();
    }
    fs::create_dir(dir.path().join("dest")).unwrap();
    let Some(dest) = through_gvfs(&dir.path().join("dest")) else {
        eprintln!("GVfs FUSE with the localtest backend not available, skipping");
        return;
    };
    // Warms up GIO's own connections, which stay for the life of the process.
    transfer(&JobCtx::new(), &[src.join("f0")], &dest, Mode::Copy, &opts()).unwrap();
    let before = open_fds();
    let ctx = JobCtx::new();
    transfer(&ctx, &[src], &dest, Mode::Copy, &opts()).unwrap();
    assert!(ctx.errors().is_empty(), "{:?}", ctx.errors());
    assert_eq!(fs::read_dir(dir.path().join("dest/src")).unwrap().count(), 300);
    let after = open_fds();
    assert!(after < before + 20, "{before} descriptors open before the copy, {after} after");
}

#[test]
fn rename_replacing_overwrites_files_and_folders() {
    use failbrauwser::ops::copy::rename_replacing;
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    // A file over a file.
    fs::write(d.join("new.txt"), "new").unwrap();
    fs::write(d.join("old.txt"), "old").unwrap();
    rename_replacing(&d.join("new.txt"), &d.join("old.txt")).unwrap();
    assert_eq!(fs::read_to_string(d.join("old.txt")).unwrap(), "new");
    assert!(!d.join("new.txt").exists());
    // A folder over a folder with contents: only the renamed folder's contents remain.
    fs::create_dir_all(d.join("A/inner")).unwrap();
    fs::write(d.join("A/inner/x"), "a").unwrap();
    fs::create_dir_all(d.join("B/other")).unwrap();
    fs::write(d.join("B/other/y"), "b").unwrap();
    rename_replacing(&d.join("A"), &d.join("B")).unwrap();
    assert!(!d.join("A").exists());
    assert_eq!(fs::read_to_string(d.join("B/inner/x")).unwrap(), "a");
    assert!(!d.join("B/other").exists());
    // A file over a folder and a folder over a file.
    fs::write(d.join("f"), "file").unwrap();
    rename_replacing(&d.join("f"), &d.join("B")).unwrap();
    assert_eq!(fs::read_to_string(d.join("B")).unwrap(), "file");
    fs::create_dir(d.join("D")).unwrap();
    rename_replacing(&d.join("D"), &d.join("B")).unwrap();
    assert!(d.join("B").is_dir());
    // Nothing in the way: a plain rename; a missing source fails without touching the target.
    rename_replacing(&d.join("B"), &d.join("C")).unwrap();
    assert!(d.join("C").is_dir() && !d.join("B").exists());
    assert!(rename_replacing(&d.join("missing"), &d.join("C")).is_err());
    assert!(d.join("C").is_dir());
}

// ── Resuming an interrupted job (README: Resuming an interrupted operation) ──

use failbrauwser::ops::copy::transfer_journaled;
use failbrauwser::ops::journal::{Journal, Stamp};

/// A context that fails the test on any question: a resume asks nothing it was answered before.
fn no_questions() -> std::sync::Arc<JobCtx> {
    JobCtx::with_answers(|q| panic!("a resumed job asked again: {q:?}"))
}

/// Copies `src` to `dst` the way the engine does it (contents and modification time).
fn copied_by_hand(src: &Path, dst: &Path) {
    fs::copy(src, dst).unwrap();
    let m = fs::metadata(src).unwrap();
    let t = |s: i64, n: i64| libc::timespec { tv_sec: s, tv_nsec: n };
    let c = std::ffi::CString::new(dst.to_str().unwrap()).unwrap();
    unsafe { libc::utimensat(libc::AT_FDCWD, c.as_ptr(), [t(m.atime(), m.atime_nsec()), t(m.mtime(), m.mtime_nsec())].as_ptr(), 0) };
}

#[test]
fn a_journaled_copy_writes_every_file_down_and_leaves_no_part_behind() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    make_tree(&src);
    let dest = dir.path().join("dest");
    fs::create_dir(&dest).unwrap();
    let path = dir.path().join("job.fbj");
    let j = Journal::create(&path, std::slice::from_ref(&src), &dest, Mode::Copy).unwrap();
    transfer_journaled(&JobCtx::new(), std::slice::from_ref(&src), &dest, Mode::Copy, &opts(), Some(&j)).unwrap();
    drop(j);
    let j = Journal::open(&path).unwrap();
    assert_eq!(j.done_count(), 3, "a.txt, sub/b.bin and sub/deep/c");
    assert_eq!(j.done_from(&src.join("sub/b.bin")), Some(dest.join("src/sub/b.bin")));
    assert_eq!(j.top_destination(&src), Some(dest.join("src")));
    assert_eq!(j.check(), Ok(()));
    let parts: Vec<_> = walk(&dest).into_iter().filter(|p| p.to_string_lossy().ends_with(".fbpart")).collect();
    assert!(parts.is_empty(), "every part was renamed into place: {parts:?}");
}

fn walk(p: &Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    for e in fs::read_dir(p).unwrap().flatten() {
        out.push(e.path());
        if e.file_type().unwrap().is_dir() {
            out.extend(walk(&e.path()));
        }
    }
    out
}

#[test]
fn a_resumed_copy_skips_finished_files_and_writes_the_cut_one_again_whole() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    make_tree(&src);
    let dest = dir.path().join("dest");
    fs::create_dir(&dest).unwrap();
    let path = dir.path().join("job.fbj");
    // The first run: the folders are made, a.txt is finished, b.bin was cut off halfway.
    let j = Journal::create(&path, std::slice::from_ref(&src), &dest, Mode::Copy).unwrap();
    j.append_top(&src, &dest.join("src"));
    fs::create_dir_all(dest.join("src/sub/deep")).unwrap();
    copied_by_hand(&src.join("a.txt"), &dest.join("src/a.txt"));
    j.append_finished(&src.join("a.txt"), &dest.join("src/a.txt"), Stamp::read(&src.join("a.txt")));
    fs::write(dest.join("src/sub/.b.bin.fbpart"), vec![3u8; 1 << 20]).unwrap();
    drop(j);
    let finished_ino = fs::metadata(dest.join("src/a.txt")).unwrap().ino();

    let j = Journal::open(&path).unwrap();
    assert_eq!(j.check(), Ok(()));
    let ctx = no_questions();
    let tops = transfer_journaled(&ctx, std::slice::from_ref(&src), &dest, Mode::Copy, &opts(), Some(&j)).unwrap();
    assert_eq!(tops, vec![(src.clone(), dest.join("src"))]);
    assert_eq!(fs::metadata(dest.join("src/a.txt")).unwrap().ino(), finished_ino, "the finished file is not written twice");
    assert_eq!(fs::read(dest.join("src/sub/b.bin")).unwrap(), vec![3u8; 3 << 20], "the cut file is written again from its start");
    assert!(!dest.join("src/sub/.b.bin.fbpart").exists(), "the half file of the break is gone");
    assert!(dest.join("src/sub/deep/c").exists());
    let snap = ctx.snapshot();
    assert_eq!(snap.bytes_done, snap.bytes_total, "the finished file's bytes count as done");
    assert!(ctx.errors().is_empty(), "{:?}", ctx.errors());
}

#[test]
fn a_resumed_copy_into_its_own_folder_fills_the_copy_it_started() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("photos");
    fs::create_dir(&src).unwrap();
    fs::write(src.join("1.jpg"), "one").unwrap();
    fs::write(src.join("2.jpg"), "two").unwrap();
    let path = dir.path().join("job.fbj");
    let j = Journal::create(&path, std::slice::from_ref(&src), dir.path(), Mode::Copy).unwrap();
    let copy = dir.path().join("photos (copy)");
    j.append_top(&src, &copy);
    fs::create_dir(&copy).unwrap();
    copied_by_hand(&src.join("1.jpg"), &copy.join("1.jpg"));
    j.append_finished(&src.join("1.jpg"), &copy.join("1.jpg"), Stamp::read(&src.join("1.jpg")));
    drop(j);

    let j = Journal::open(&path).unwrap();
    transfer_journaled(&no_questions(), std::slice::from_ref(&src), dir.path(), Mode::Copy, &opts(), Some(&j)).unwrap();
    assert_eq!(fs::read_to_string(copy.join("2.jpg")).unwrap(), "two");
    assert!(!dir.path().join("photos (copy 2)").exists(), "no second copy beside the one it was filling");
}

#[test]
fn a_resumed_job_answers_a_conflict_the_way_it_was_answered() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    fs::create_dir(&src).unwrap();
    fs::write(src.join("x.txt"), "new").unwrap();
    fs::write(src.join("y.txt"), "new y").unwrap();
    let dest = dir.path().join("dest");
    fs::create_dir_all(dest.join("src")).unwrap();
    fs::write(dest.join("src/x.txt"), "old").unwrap();
    fs::write(dest.join("src/y.txt"), "old y").unwrap();
    let path = dir.path().join("job.fbj");
    let j = Journal::create(&path, std::slice::from_ref(&src), &dest, Mode::Copy).unwrap();
    j.append_decide(&src.join("x.txt"), &dest.join("src/x.txt"), Answer::Replace);
    j.append_decide(&src.join("y.txt"), &dest.join("src/y.txt"), Answer::KeepBoth);
    drop(j);

    let j = Journal::open(&path).unwrap();
    transfer_journaled(&no_questions(), std::slice::from_ref(&src), &dest, Mode::Copy, &opts(), Some(&j)).unwrap();
    assert_eq!(fs::read_to_string(dest.join("src/x.txt")).unwrap(), "new");
    assert_eq!(fs::read_to_string(dest.join("src/y.txt")).unwrap(), "old y");
    assert_eq!(fs::read_to_string(dest.join("src/y (2).txt")).unwrap(), "new y");
}

#[test]
fn a_fresh_job_writes_its_answers_down_for_a_later_resume() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    fs::create_dir(&src).unwrap();
    fs::write(src.join("x.txt"), "new").unwrap();
    let dest = dir.path().join("dest");
    fs::create_dir_all(dest.join("src")).unwrap();
    fs::write(dest.join("src/x.txt"), "old").unwrap();
    let path = dir.path().join("job.fbj");
    let j = Journal::create(&path, std::slice::from_ref(&src), &dest, Mode::Copy).unwrap();
    transfer_journaled(&answer(Answer::Skip), std::slice::from_ref(&src), &dest, Mode::Copy, &opts(), Some(&j)).unwrap();
    drop(j);
    assert_eq!(Journal::open(&path).unwrap().decided(&dest.join("src/x.txt")), Some(Answer::Skip));
}

#[test]
fn a_resumed_move_that_went_over_before_the_break_is_not_asked_about_again() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = (dir.path().join("a.txt"), dir.path().join("b.txt"));
    fs::write(&a, "a").unwrap();
    fs::write(&b, "b").unwrap();
    let dest = dir.path().join("dest");
    fs::create_dir(&dest).unwrap();
    let path = dir.path().join("job.fbj");
    let j = Journal::create(&path, &[a.clone(), b.clone()], &dest, Mode::Move).unwrap();
    let stamp = Stamp::read(&a);
    fs::rename(&a, dest.join("a.txt")).unwrap();
    j.append_finished(&a, &dest.join("a.txt"), stamp);
    drop(j);

    let j = Journal::open(&path).unwrap();
    assert_eq!(j.check(), Ok(()));
    let ctx = no_questions();
    let tops = transfer_journaled(&ctx, &[a.clone(), b.clone()], &dest, Mode::Move, &opts(), Some(&j)).unwrap();
    // Both are the job's, so Undo takes both back to where they came from.
    assert_eq!(tops, vec![(a.clone(), dest.join("a.txt")), (b.clone(), dest.join("b.txt"))]);
    assert!(!b.exists() && dest.join("b.txt").exists());
    assert!(ctx.errors().is_empty(), "{:?}", ctx.errors());
}

#[test]
fn a_part_name_taken_by_a_stranger_is_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("f.txt");
    fs::write(&src, "data").unwrap();
    let dest = dir.path().join("dest");
    fs::create_dir(&dest).unwrap();
    fs::write(dest.join(".f.txt.fbpart"), "someone else's").unwrap();
    transfer(&JobCtx::new(), std::slice::from_ref(&src), &dest, Mode::Copy, &opts()).unwrap();
    assert_eq!(fs::read_to_string(dest.join("f.txt")).unwrap(), "data");
    assert_eq!(fs::read_to_string(dest.join(".f.txt.fbpart")).unwrap(), "someone else's", "only a resumed job removes a part it finds");
}
