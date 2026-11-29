//! Drives read through the archive helper's own file system readers, without mounting them
//! (README: *Drives this computer cannot mount*): which volumes are offered, when a write is
//! refused, and the drives that are open. Opening a device is the platform's business
//! ([`open`]); everything here but the open devices themselves is plain data and testable.

pub mod open;

use crate::archive::client::DeviceFile;
use crate::archive::{ArchiveError, Helper};
use crate::drives::Volume;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

/// The path a volume's device is opened by: its node on Linux (`/dev/sdb1`), its volume on Windows
/// (`\\.\E:` for the drive `E:\`). Phones, shares and network drives have none.
pub fn device_path(v: &Volume) -> Option<PathBuf> {
    if v.is_device() || !v.share_uri.is_empty() || v.network {
        return None;
    }
    if v.device.starts_with("/dev/") {
        return Some(PathBuf::from(&v.device));
    }
    windows_letter(&v.device).map(|letter| PathBuf::from(format!(r"\\.\{letter}:")))
}

/// `E` for a drive root as Windows lists one (`E:\`).
fn windows_letter(device: &str) -> Option<char> {
    let b = device.as_bytes();
    (b.len() == 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\').then(|| (b[0] as char).to_ascii_uppercase())
}

/// Whether the system itself has a file system on the volume in use: on Linux one mounted anywhere,
/// on Windows (where every drive letter is listed) a file system it names.
fn system_reads(v: &Volume) -> bool {
    if windows_letter(&v.device).is_some() { !v.fs_type.is_empty() } else { !v.mount_points.is_empty() }
}

/// Whether *Open Without Mounting* is offered for a volume: a partition or drive of this machine that
/// the system does not have in use, and that is no encrypted container (its own unlock opens it), no
/// container of LVM volumes and no swap.
pub fn offered(v: &Volume) -> bool {
    device_path(v).is_some()
        && !system_reads(v)
        && !v.fs_type.starts_with("crypto")
        && !v.unlocked
        && v.fs_type != crate::lvm::PV_TYPE
        && v.fs_type != "swap"
}

/// Whether a click on the volume opens it through the readers rather than mounting it: nothing the
/// system could mount is known on it.
pub fn opens_unmounted(v: &Volume) -> bool {
    offered(v) && !v.mountable
}

/// Whether a failed mount is worth handing to the readers: not when the person refused the password
/// prompt, which is an answer rather than a failure.
pub fn mount_failure_falls_back(error: &str) -> bool {
    let e = error.to_lowercase();
    !(e.contains("not authorized") || e.contains("dismissed") || e.contains("cancel"))
}

/// What the side panel says under a volume that is opened without mounting on a click.
pub const UNKNOWN_HINT: &str = "Unknown file system — click to open";

/// The folders `/proc/self/mountinfo` has the device `major:minor` mounted on, whatever name it was
/// mounted by (`/dev/sdb1`, `/dev/disk/by-uuid/…`, a mapper name).
pub fn mounts_of(major: u32, minor: u32, mountinfo: &str) -> Vec<PathBuf> {
    let wanted = format!("{major}:{minor}");
    mountinfo
        .lines()
        .filter_map(|line| {
            let mut f = line.split(' ');
            let (_, _, dev, _, at) = (f.next()?, f.next()?, f.next()?, f.next()?, f.next()?);
            (dev == wanted).then(|| PathBuf::from(crate::drives::unescape_mount(at)))
        })
        .collect()
}

/// The sentence that refuses a write while the system has the volume mounted.
pub fn mounted_refusal(device: &Path, at: &[PathBuf]) -> Option<String> {
    let first = at.first()?;
    Some(format!(
        "{} is mounted at {}: the system reads it there, so failBrauwser does not write to it besides. Unmount it first.",
        device.display(),
        first.display()
    ))
}

/// Why writing to the device at `path` is refused right now, if it is: the system has it mounted.
/// Asked before every edit, since a drive can be mounted by anyone at any moment.
pub fn write_refusal(path: &Path) -> Option<String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{FileTypeExt, MetadataExt};
        let m = std::fs::metadata(path).ok()?;
        if !m.file_type().is_block_device() {
            return None;
        }
        let (major, minor) = (libc::major(m.rdev()), libc::minor(m.rdev()));
        let text = std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
        mounted_refusal(path, &mounts_of(major, minor, &text))
    }
    #[cfg(windows)]
    {
        open::windows_refusal(path)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        None
    }
}

/// Whether `path` names a device rather than a file: one opened here, or a block device node
/// (Linux), or a raw volume or disk path (Windows).
pub fn is_device_path(path: &Path) -> bool {
    if sessions().lock().unwrap().contains_key(path) {
        return true;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileTypeExt;
        std::fs::metadata(path).is_ok_and(|m| m.file_type().is_block_device())
    }
    #[cfg(windows)]
    {
        path.to_string_lossy().starts_with(r"\\.\")
    }
    #[cfg(not(any(unix, windows)))]
    false
}

// ── The open drives ─────────────────────────────────────────────────────

fn sessions() -> &'static Mutex<HashMap<PathBuf, Helper>> {
    static S: OnceLock<Mutex<HashMap<PathBuf, Helper>>> = OnceLock::new();
    S.get_or_init(Default::default)
}

/// Keeps an opened drive and answers the helper of its own that serves it (see [`Helper::for_device`]).
/// A drive opened again replaces the one before.
pub fn register(device: DeviceFile, base: &Helper) -> Helper {
    let path = device.path.clone();
    let helper = base.for_device(Arc::new(device));
    if let Some(old) = sessions().lock().unwrap().insert(path, helper.clone()) {
        old.shutdown();
    }
    helper
}

/// The helper serving the drive at `path`, opening the drive first when it is not open yet (which
/// may ask for the administrator password). Blocks: call it from a worker thread.
pub fn helper(path: &Path, base: &Helper) -> Result<Helper, ArchiveError> {
    if let Some(h) = sessions().lock().unwrap().get(path) {
        return Ok(h.clone());
    }
    let device = open::open(path).map_err(|e| ArchiveError::new("permission", e))?;
    Ok(register(device, base))
}

/// Whether the drive at `path` is open here.
pub fn is_open(path: &Path) -> bool {
    sessions().lock().unwrap().contains_key(path)
}

/// Closes the drive at `path` (before it is mounted or ejected, which an exclusive open would
/// refuse). Answers whether it was open.
pub fn close(path: &Path) -> bool {
    let helper = sessions().lock().unwrap().remove(path);
    match helper {
        Some(h) => {
            h.shutdown();
            true
        }
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vol(device: &str, fs: &str, mounted: &[&str], mountable: bool) -> Volume {
        Volume { device: device.into(), fs_type: fs.into(), mount_points: mounted.iter().map(PathBuf::from).collect(), mountable, ..Default::default() }
    }

    #[test]
    fn devices_are_named_by_their_node_or_their_raw_volume() {
        assert_eq!(device_path(&vol("/dev/sdb1", "hfsplus", &[], true)), Some(PathBuf::from("/dev/sdb1")));
        assert_eq!(device_path(&vol("e:\\", "", &["e:\\"], false)), Some(PathBuf::from(r"\\.\E:")));
        let phone = Volume { protocol: "mtp".into(), device: "mtp://phone".into(), ..Default::default() };
        assert_eq!(device_path(&phone), None);
        let share = Volume { device: "Z:\\".into(), network: true, ..Default::default() };
        assert_eq!(device_path(&share), None);
        assert_eq!(device_path(&vol("nas:/export", "nfs", &["/mnt"], true)), None);
    }

    #[test]
    fn only_volumes_the_system_leaves_alone_are_offered() {
        // Given a stick the kernel cannot mount, an unknown partition, and volumes in use.
        assert!(offered(&vol("/dev/sdb1", "hfsplus", &[], true)), "not mounted: offered");
        assert!(offered(&vol("/dev/sdc1", "", &[], false)), "unknown contents: offered");
        assert!(!offered(&vol("/dev/sdb1", "vfat", &["/run/media/me/STICK"], true)), "mounted: the system reads it");
        assert!(!offered(&vol("/dev/sdb2", "crypto_LUKS", &[], false)), "a locked container unlocks instead");
        assert!(!offered(&vol("/dev/sdb3", "LVM2_member", &[], false)));
        assert!(!offered(&vol("/dev/sdb4", "swap", &[], false)));
        let unlocked = Volume { unlocked: true, ..vol("/dev/sdb5", "crypto_LUKS", &[], false) };
        assert!(!offered(&unlocked));
        // Windows lists every letter: a raw volume (no file system named) is offered, a formatted one not.
        assert!(offered(&vol("F:\\", "", &["F:\\"], false)));
        assert!(!offered(&vol("C:\\", "NTFS", &["C:\\"], true)));
    }

    #[test]
    fn a_click_opens_unmounted_only_what_cannot_be_mounted() {
        assert!(opens_unmounted(&vol("/dev/sdc1", "", &[], false)));
        assert!(!opens_unmounted(&vol("/dev/sdb1", "hfsplus", &[], true)), "a mountable volume is mounted first");
        assert!(!opens_unmounted(&vol("/dev/sdb1", "", &["/mnt"], false)));
    }

    #[test]
    fn a_failed_mount_falls_back_unless_the_password_was_refused() {
        assert!(mount_failure_falls_back("Error mounting /dev/sdb1 at /run/media/me/X: unknown filesystem type 'apfs'"));
        assert!(mount_failure_falls_back("Error mounting /dev/sdb1: wrong fs type, bad option, bad superblock"));
        assert!(!mount_failure_falls_back("Not authorized to perform operation"));
        assert!(!mount_failure_falls_back("Request dismissed"));
    }

    #[test]
    fn mounts_are_found_by_device_number_whatever_name_mounted_them() {
        let text = "\
22 1 259:2 / / rw,relatime shared:1 - ext4 /dev/nvme0n1p2 rw
25 22 8:17 / /run/media/me/My\\040Stick rw - exfat /dev/disk/by-uuid/1234 rw
26 22 8:17 /sub /bind rw - exfat /dev/sdb1 rw
27 22 8:18 / /other rw - vfat /dev/sdb2 rw
";
        assert_eq!(mounts_of(8, 17, text), vec![PathBuf::from("/run/media/me/My Stick"), PathBuf::from("/bind")]);
        assert!(mounts_of(8, 19, text).is_empty());
        let why = mounted_refusal(Path::new("/dev/sdb1"), &mounts_of(8, 17, text)).unwrap();
        assert!(why.contains("/dev/sdb1") && why.contains("/run/media/me/My Stick") && why.contains("Unmount"));
        assert_eq!(mounted_refusal(Path::new("/dev/sdb1"), &[]), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_file_is_never_refused_as_mounted_and_is_no_device() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("image.img");
        std::fs::write(&f, b"x").unwrap();
        assert_eq!(write_refusal(&f), None);
        assert!(!is_device_path(&f));
    }
}
