//! Drives opened without mounting (README: *Drives this computer cannot mount*), end to end: a
//! volume made by the real mkfs tools is opened as a device is — an open file handed to a helper
//! process of its own, named by a device path that is no file — browsed and edited through the VFS,
//! and checked afterwards by the real fsck tools. Skipped where the helper or a tool is missing.

#![cfg(unix)]

use failbrauwser::archive::client::{DeviceFile, locate_helper};
use failbrauwser::archive::vfs::Vfs;
use failbrauwser::archive::Helper;
use failbrauwser::blockdev;
use failbrauwser::location::ArchiveLoc;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn helper() -> Option<Helper> {
    let exe = locate_helper();
    if !exe.is_file() {
        eprintln!("fb-archive helper not built, skipping ({})", exe.display());
        return None;
    }
    Some(Helper::new(exe))
}

fn tool(name: &str) -> Option<PathBuf> {
    ["/usr/bin", "/usr/sbin", "/sbin", "/bin"].iter().map(|d| Path::new(d).join(name)).find(|p| p.is_file())
}

fn run(tool: &Path, args: &[&str]) -> (bool, String) {
    let out = Command::new(tool).args(args).output().unwrap();
    (out.status.success(), format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)))
}

/// An image of `mb` MiB made by `mkfs` with `args`, or `None` where the tool is missing.
fn image(dir: &Path, name: &str, mb: u64, mkfs: &str, args: &[&str]) -> Option<PathBuf> {
    let Some(mkfs) = tool(mkfs) else {
        eprintln!("{mkfs} missing, skipping");
        return None;
    };
    let img = dir.join(name);
    fs::File::create(&img).unwrap().set_len(mb << 20).unwrap();
    let mut all: Vec<&str> = args.to_vec();
    let path = img.to_string_lossy().into_owned();
    all.push(&path);
    let (ok, out) = run(&mkfs, &all);
    assert!(ok, "{out}");
    Some(img)
}

/// The image handed over the way a drive is: its open file, under a device path that is no file, so
/// nothing can reach the volume but through the handed-over file.
fn hand_over(img: &Path, device: &str, writable: bool, base: &Helper) -> PathBuf {
    let file = fs::OpenOptions::new().read(true).write(writable).open(img).unwrap();
    let size = file.metadata().unwrap().len();
    let path = PathBuf::from(device);
    assert!(!path.exists(), "the device path names nothing on disk");
    blockdev::register(DeviceFile { path: path.clone(), file, size, writable }, base);
    path
}

fn names(v: &Vfs, loc: &ArchiveLoc, dir: &str) -> Vec<String> {
    let a = v.archive(loc).unwrap();
    let mut n: Vec<String> = a.tree.children(dir).unwrap_or_default().iter().map(|n| n.name.clone()).collect();
    n.sort();
    n
}

fn sha(path: &Path) -> Vec<u8> {
    use sha2::Digest;
    sha2::Sha256::digest(fs::read(path).unwrap()).to_vec()
}

#[test]
fn an_ext4_drive_is_browsed_and_edited_through_the_handed_over_file() {
    let Some(h) = helper() else { return };
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("src");
    fs::create_dir_all(src.join("photos")).unwrap();
    fs::write(src.join("photos/cat.jpg"), vec![0xFFu8; 70_000]).unwrap();
    fs::write(src.join("readme.txt"), "made by mkfs.ext4").unwrap();
    let Some(img) = image(d.path(), "stick.img", 32, "mkfs.ext4", &["-q", "-L", "STICK", "-d", &src.to_string_lossy()]) else { return };
    let size = fs::metadata(&img).unwrap().len();
    let dev = hand_over(&img, "/dev/fb-test-ext4-stick", true, &h);
    let v = Vfs::new(h.clone(), d.path().join("cache"));
    let loc = ArchiveLoc::root(dev.clone());

    // What mkfs put there reads back.
    let a = v.archive(&loc).unwrap();
    assert_eq!(a.format, "Ext");
    assert!(a.writable, "{:?}", a.readonly_reason);
    assert!(names(&v, &loc, "").contains(&"photos".to_string()));
    assert_eq!(names(&v, &loc, "photos"), vec!["cat.jpg"]);
    let out = d.path().join("out");
    let got = v.extract(&loc, &["readme.txt".into()], &out).unwrap();
    assert_eq!(fs::read_to_string(&got[0]).unwrap(), "made by mkfs.ext4");

    // Edits land on the volume.
    fs::write(d.path().join("new.txt"), "written by failBrauwser").unwrap();
    v.add(&loc, &[(d.path().join("new.txt"), "photos/new.txt".into())]).unwrap();
    v.mkdir(&loc, "albums").unwrap();
    v.rename(&loc, "readme.txt", "albums/readme.txt").unwrap();
    v.remove(&loc, &["photos/cat.jpg".into()]).unwrap();
    assert_eq!(names(&v, &loc, "photos"), vec!["new.txt"], "the listing follows the edits at once");
    assert_eq!(names(&v, &loc, "albums"), vec!["readme.txt"]);
    blockdev::close(&dev);

    // The real tools agree: a clean file system with the edits in it, its label and size kept.
    assert_eq!(fs::metadata(&img).unwrap().len(), size);
    let p = img.to_string_lossy().into_owned();
    if let Some(fsck) = tool("e2fsck") {
        let (ok, text) = run(&fsck, &["-fn", &p]);
        assert!(ok, "{text}");
    }
    if let Some(debugfs) = tool("debugfs") {
        assert!(run(&debugfs, &["-R", "cat /photos/new.txt", &p]).1.contains("written by failBrauwser"));
        assert!(run(&debugfs, &["-R", "cat /albums/readme.txt", &p]).1.contains("made by mkfs.ext4"));
        assert!(!run(&debugfs, &["-R", "ls /photos", &p]).1.contains("cat.jpg"));
    }
    if let Some(label) = tool("e2label") {
        assert!(run(&label, &[&p]).1.contains("STICK"));
    }
}

#[test]
fn a_fat_drive_is_edited_in_place() {
    let Some(h) = helper() else { return };
    let d = tempfile::tempdir().unwrap();
    let Some(img) = image(d.path(), "card.img", 64, "mkfs.vfat", &["-F", "32", "-n", "CARD"]) else { return };
    let dev = hand_over(&img, "/dev/fb-test-fat-card", true, &h);
    let v = Vfs::new(h.clone(), d.path().join("cache"));
    let loc = ArchiveLoc::root(dev.clone());
    fs::write(d.path().join("a.txt"), "on the card").unwrap();
    v.mkdir(&loc, "DCIM").unwrap();
    v.add(&loc, &[(d.path().join("a.txt"), "DCIM/a.txt".into())]).unwrap();
    assert_eq!(names(&v, &loc, "DCIM"), vec!["a.txt"]);
    blockdev::close(&dev);
    let p = img.to_string_lossy().into_owned();
    if let Some(fsck) = tool("fsck.fat") {
        let (ok, text) = run(&fsck, &["-n", &p]);
        assert!(ok, "{text}");
    }
    if let Some(mtype) = tool("mtype") {
        assert_eq!(run(&mtype, &["-i", &p, "::/DCIM/a.txt"]).1, "on the card");
    }
}

#[test]
fn a_drive_opened_read_only_is_never_written() {
    let Some(h) = helper() else { return };
    let d = tempfile::tempdir().unwrap();
    let Some(img) = image(d.path(), "ro.img", 32, "mkfs.vfat", &[]) else { return };
    let before = sha(&img);
    let dev = hand_over(&img, "/dev/fb-test-fat-readonly", false, &h);
    let v = Vfs::new(h.clone(), d.path().join("cache"));
    let loc = ArchiveLoc::root(dev.clone());
    let a = v.archive(&loc).unwrap();
    assert!(!a.writable);
    fs::write(d.path().join("a.txt"), "x").unwrap();
    assert!(v.add(&loc, &[(d.path().join("a.txt"), "a.txt".into())]).is_err());
    blockdev::close(&dev);
    assert_eq!(sha(&img), before);
}

/// Minix's editor cannot make a lone empty folder: it either lays the volume out anew, smaller than
/// the drive, or answers success without the folder (measured 2026-11-30). The volume is writable, and
/// that edit is refused — by the drive keeping its size or by the volume not reading back with the
/// folder in it — with not a byte of the drive written.
#[test]
fn an_edit_the_volume_does_not_take_writes_nothing() {
    let Some(h) = helper() else { return };
    let d = tempfile::tempdir().unwrap();
    let Some(img) = image(d.path(), "minix.img", 16, "mkfs.minix", &[]) else { return };
    let before = sha(&img);
    let dev = hand_over(&img, "/dev/fb-test-minix", true, &h);
    let v = Vfs::new(h.clone(), d.path().join("cache"));
    let loc = ArchiveLoc::root(dev.clone());
    let a = v.archive(&loc).unwrap();
    assert!(a.writable, "{:?}", a.readonly_reason);
    let refused = format!("{:?}", v.mkdir(&loc, "x").expect_err("the folder the editor does not make is refused"));
    assert!(refused.contains("keeps its size") || refused.contains("not on the volume it made"), "{refused}");
    blockdev::close(&dev);
    assert_eq!(sha(&img), before, "not a byte written");
}

/// The privileged opening, with a stand-in for pkexec (`env`: no password, no root): the run opens
/// the drive and hands the open file back over its standard output.
#[test]
fn the_privileged_run_hands_the_open_drive_back() {
    let Some(h) = helper() else { return };
    let d = tempfile::tempdir().unwrap();
    let Some(img) = image(d.path(), "priv.img", 32, "mkfs.vfat", &["-n", "PRIV"]) else { return };
    let exe = Path::new(env!("CARGO_BIN_EXE_failbrauwser"));
    let device = blockdev::open::privileged_through("env", exe, &img).unwrap();
    assert!(device.writable);
    assert_eq!(device.size, 32 << 20);
    // Named as the device the window asked for, read through the file the run handed over.
    let path = device.path.clone();
    blockdev::register(device, &h);
    let v = Vfs::new(h.clone(), d.path().join("cache"));
    let loc = ArchiveLoc::root(path.clone());
    assert_eq!(v.archive(&loc).unwrap().format, "Fat");
    fs::write(d.path().join("b.txt"), "through the handed-over file").unwrap();
    v.add(&loc, &[(d.path().join("b.txt"), "b.txt".into())]).unwrap();
    blockdev::close(&path);
    if let Some(mtype) = tool("mtype") {
        assert_eq!(run(&mtype, &["-i", &img.to_string_lossy(), "::/b.txt"]).1, "through the handed-over file");
    }
    // A path that is not there: the run's own refusal comes back, and nothing is opened.
    let err = blockdev::open::privileged_through("env", exe, &d.path().join("gone")).unwrap_err();
    assert!(err.contains("gone"), "{err}");
}
