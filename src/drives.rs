//! Drives and volumes: from UDisks2 (what `udisksctl` and every desktop use) or, without it,
//! from the kernel's mount table. Plus fill levels via `statvfs`.

use gtk::glib;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Volume {
    /// `/dev/sda1`
    pub device: String,
    pub label: String,
    /// The long name this volume's own files pin (README: *Device icons*): empty where they pin none, and the
    /// name this volume is listed by where they do. `src\fsformat::icon::shown` reads it back.
    pub pinned_name: String,
    /// ext4, vfat, ntfs, crypto_LUKS, …
    pub fs_type: String,
    pub size: u64,
    pub mount_points: Vec<PathBuf>,
    /// Model of the drive it is on ("SanDisk Ultra").
    pub drive_name: String,
    pub removable: bool,
    pub usb: bool,
    pub optical: bool,
    pub ejectable: bool,
    /// UDisks2 object paths, for mounting and ejecting.
    pub block_object: String,
    pub drive_object: String,
    /// Has a filesystem UDisks2 can mount.
    pub mountable: bool,
    /// A system volume (root, boot, …) as UDisks2 sees it.
    pub system: bool,
    /// An encrypted container that is unlocked: its contents are a volume of their own.
    pub unlocked: bool,
    /// For the contents of an unlocked container: the container's UDisks2 object, locked
    /// again after unmounting.
    pub crypto_backing: String,
    /// An unlocked encrypted container holding LVM volumes rather than a file system.
    pub lvm_inside: bool,
    /// For an LVM volume inside an unlocked container: the container's UDisks2 object.
    pub lvm_backing: String,
    pub uuid: String,
    /// File system version ("1.0" for ext4, "FAT32", …).
    pub fs_version: String,
    pub read_only: bool,
    pub partition_number: u32,
    pub partition_name: String,
    /// Partition type (GPT GUID or MBR code).
    pub partition_type: String,
    pub serial: String,
    pub revision: String,
    /// Connection, in the drives model's words: "usb", "sdio", "mmc", "nvme", "sata", "ata", "scsi",
    /// "raid", "virtual", "ieee1394" … Whatever the machine answers is kept as it answered it, so an
    /// NVMe drive behind a translating driver reads as that driver answers it; only an answer of
    /// "unknown" leaves the word empty.
    pub bus: String,
    /// -1 unknown, 0 solid state, otherwise spindle speed.
    pub rotation_rate: i32,
    pub drive_size: u64,
    /// A phone or camera reached through GVfs ("mtp", "gphoto2", "afc"), empty for a block
    /// device. `device` then holds its address, `drive_name` its name and `label` the
    /// storage ("Internal shared storage").
    pub protocol: String,
    /// The image file a loop device shows (a mounted `.iso`, `.img`, …).
    pub backing_file: Option<PathBuf>,
    /// The UDisks2 object of that loop device (detached on eject).
    pub loop_object: String,
    /// A network share mounted through GVfs: its address (`smb://nas/Music`).
    pub share_uri: String,
    /// A drive the machine itself calls remote (Windows' `DRIVE_REMOTE`), whether or not a folder on it is
    /// mounted here and whether or not its origin can be named: it has no volume this machine can format.
    pub network: bool,
    /// The file systems this volume could be formatted to, in the words of the README's option table
    /// (`src\fsformat`), narrowed by what this machine answers and by the volume's own size and kind.
    /// Empty where a volume is refused outright or where the machine says nothing about its formats.
    pub supported_file_systems: Vec<String>,
    /// The picture this volume names for itself: the image file its own marked files point at, in its root
    /// (README: *Device icons*). Nothing where they name none, so the themed picture of its kind is drawn.
    pub picture_file: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Usage {
    pub total: u64,
    pub used: u64,
    pub free: u64,
}

impl Usage {
    pub fn fraction(&self) -> f64 {
        if self.total == 0 { 0.0 } else { self.used as f64 / self.total as f64 }
    }
}

impl Volume {
    /// What to call it: the long name its own files pin, else the label, else the folder it is mounted on
    /// (unless that is just a stand-in under `/run/media`), else drive model plus size, else device.
    pub fn title(&self) -> String {
        // The volume's own statement about its name comes before anything the machine or a mount point calls
        // it, which is the whole point of pinning one (README: *Device icons*).
        if !self.pinned_name.is_empty() {
            return self.pinned_name.clone();
        }
        if self.is_device() {
            return if self.drive_name.is_empty() { "Phone".into() } else { self.drive_name.clone() };
        }
        if !self.share_uri.is_empty() {
            return crate::network::uri_name(&self.share_uri);
        }
        if let Some(name) = self.backing_file.as_ref().and_then(|f| f.file_name()) {
            // A mounted image: by its file, with the partition where it has several.
            let name = name.to_string_lossy();
            return match (self.partition_number, self.label.is_empty()) {
                (0, _) => name.into_owned(),
                (_, false) => format!("{} ({name})", self.label),
                (n, true) => format!("{name} (partition {n})"),
            };
        }
        if !self.label.is_empty() {
            return self.label.clone();
        }
        if self.mount_points.iter().any(|m| m == Path::new("/")) {
            return "File System".into();
        }
        if let Some(m) = self.mount_point() {
            if m == Path::new("/home") {
                return "Home".into();
            }
            let automounted = m.starts_with("/run/media") || m.starts_with("/media");
            if let Some(name) = m.file_name().filter(|_| !automounted) {
                return name.to_string_lossy().into_owned();
            }
        }
        if self.size > 0 {
            let size = crate::fs::format::human_size(self.size);
            if !self.drive_name.is_empty() {
                return format!("{size} {}", self.drive_name);
            }
            return format!("{size} Volume");
        }
        self.device.clone()
    }

    pub fn icon_names(&self) -> Vec<&'static str> {
        if !self.share_uri.is_empty() {
            return vec!["folder-remote", "network-server", "network-workgroup", "drive-harddisk"];
        }
        if let Some(kind) = self.device_kind() {
            kind.icon_names()
        } else if self.optical {
            vec!["drive-optical", "media-optical", "drive-harddisk"]
        } else if self.usb {
            vec!["drive-removable-media-usb", "drive-removable-media", "drive-harddisk-usb", "drive-harddisk"]
        } else if self.removable {
            vec!["drive-removable-media", "media-flash", "drive-harddisk"]
        } else {
            vec!["drive-harddisk", "drive-harddisk-solidstate"]
        }
    }

    pub fn mount_point(&self) -> Option<&PathBuf> {
        self.mount_points.first()
    }

    /// An encrypted container that is locked: opening it asks for the passphrase.
    pub fn is_locked(&self) -> bool {
        self.fs_type.starts_with("crypto") && !self.unlocked && !self.block_object.is_empty()
    }

    /// An unlocked container whose LVM volumes are not open yet: opening it opens them.
    pub fn lvm_closed(&self) -> bool {
        self.unlocked && self.lvm_inside
    }

    /// A phone or camera rather than a block device.
    pub fn is_device(&self) -> bool {
        !self.protocol.is_empty()
    }

    pub fn device_kind(&self) -> Option<crate::devices::DeviceKind> {
        crate::devices::DeviceKind::from_protocol(&self.protocol)
    }
}

/// Mount points of the system itself rather than of the user's files (and everything below
/// them: `/boot/efi`).
const SYSTEM_MOUNTS: &[&str] = &["/boot", "/efi", "/usr", "/var", "/opt", "/srv", "/tmp", "/root", "/nix", "/gnu", "/snap", "/recovery", "/swap"];

/// The timeout of a UDisks2 call that may ask for the administrator password: none (`G_MAXINT`), since
/// it waits for a person at polkit's prompt, not for a machine. D-Bus's default (`-1`, 25 s) cut such a
/// call off while the prompt was still open.
pub const AUTH_TIMEOUT_MS: i32 = i32::MAX;

pub fn is_system_mount(m: &Path) -> bool {
    SYSTEM_MOUNTS.iter().any(|s| m.starts_with(s))
}

/// Partition types that never hold the user's files: EFI, BIOS boot, extended boot,
/// Microsoft reserved, Windows recovery, swap, extended partitions.
fn is_system_partition(t: &str) -> bool {
    matches!(
        t.to_ascii_lowercase().as_str(),
        "c12a7328-f81f-11d2-ba4b-00a0c93ec93b"
            | "0xef"
            | "21686148-6449-6e6f-744e-656564454649"
            | "bc13c2ff-59e6-4262-a352-b275fd6f7172"
            | "e3c9e316-0b5c-4db8-817d-f92df00215ae"
            | "de94bba4-06d1-4d40-a16a-bfd50179d6ac"
            | "0x27"
            | "0657fd6d-a4ab-43c4-84e5-0933c84b4f4f"
            | "0x82"
            | "0x05"
            | "0x0f"
    )
}

/// The volumes that hold the user's files, for the side panel: without the system's own
/// (`/boot`, EFI, swap…), without `/` when the home folder is on a volume of its own, and
/// without encrypted containers that are unlocked (their contents are listed). Phones stay.
pub fn user_volumes(all: &[Volume], home: &Path) -> Vec<Volume> {
    let root = Path::new("/");
    let home_elsewhere = all.iter().flat_map(|v| &v.mount_points).any(|m| m != root && !is_system_mount(m) && home.starts_with(m));
    all.iter()
        .filter(|v| {
            if v.is_device() {
                return true;
            }
            // An unlocked container is shown by its contents; one with LVM volumes inside
            // that are not open yet stays, to open them.
            if v.unlocked {
                return v.lvm_inside && !v.system && !all.iter().any(|x| x.lvm_backing == v.block_object);
            }
            if v.mount_points.is_empty() {
                return !is_system_partition(&v.partition_type);
            }
            v.mount_points.iter().any(|m| if m == root { !home_elsewhere } else { !is_system_mount(m) })
        })
        .map(|v| {
            let mut v = v.clone();
            if !v.is_device() {
                v.mount_points.retain(|m| if m == root { !home_elsewhere } else { !is_system_mount(m) });
            }
            v
        })
        .collect()
}

/// Fill level of a mounted filesystem.
pub fn usage(mount_point: &Path) -> Option<Usage> {
    #[cfg(unix)]
    return unix_usage(mount_point);
    #[cfg(windows)]
    return win_usage(mount_point);
    #[cfg(not(any(unix, windows)))]
    {
        let _ = mount_point;
        None
    }
}

#[cfg(unix)]
fn unix_usage(mount_point: &Path) -> Option<Usage> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let c = CString::new(mount_point.as_os_str().as_bytes()).ok()?;
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut st) } != 0 {
        return None;
    }
    let f = st.f_frsize as u64;
    let total = st.f_blocks as u64 * f;
    Some(Usage { total, used: (st.f_blocks as u64 - st.f_bfree as u64) * f, free: st.f_bavail as u64 * f })
}

#[cfg(windows)]
fn win_usage(mount_point: &Path) -> Option<Usage> {
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let w = crate::win::longpath::wide(mount_point);
    let (mut free, mut total, mut total_free) = (0u64, 0u64, 0u64);
    if unsafe { GetDiskFreeSpaceExW(windows::core::PCWSTR(w.as_ptr()), Some(&raw mut free), Some(&raw mut total), Some(&raw mut total_free)) }.is_err() {
        return None;
    }
    Some(Usage { total, used: total.saturating_sub(total_free), free })
}

fn bytes_to_string(v: &glib::Variant) -> String {
    // UDisks2 byte strings are NUL terminated.
    let bytes: Vec<u8> = v.fixed_array::<u8>().map(|b| b.to_vec()).unwrap_or_default();
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

type Props = HashMap<String, glib::Variant>;

fn props(v: &glib::Variant) -> Props {
    let mut m = HashMap::new();
    for i in 0..v.n_children() {
        let entry = v.child_value(i);
        let key: String = entry.child_value(0).get().unwrap_or_default();
        let val = entry.child_value(1);
        let val = val.as_variant().unwrap_or(val);
        m.insert(key, val);
    }
    m
}

fn s(p: &Props, k: &str) -> String {
    p.get(k).and_then(|v| v.get::<String>()).unwrap_or_default()
}

fn b(p: &Props, k: &str) -> bool {
    p.get(k).and_then(|v| v.get::<bool>()).unwrap_or(false)
}

fn u(p: &Props, k: &str) -> u64 {
    p.get(k).and_then(|v| v.get::<u64>()).unwrap_or(0)
}

fn i(p: &Props, k: &str) -> i32 {
    p.get(k).and_then(|v| v.get::<i32>()).unwrap_or(-1)
}

fn n(p: &Props, k: &str) -> u32 {
    p.get(k).and_then(|v| v.get::<u32>()).unwrap_or(0)
}

fn o(p: &Props, k: &str) -> String {
    p.get(k).and_then(|v| v.str().map(str::to_string)).unwrap_or_default()
}

/// object path → interface name → properties, from UDisks2's `GetManagedObjects`.
type Objects = HashMap<String, HashMap<String, Props>>;

fn objects(reply: &glib::Variant) -> Objects {
    let objects = if reply.type_().as_str().starts_with('(') { reply.child_value(0) } else { reply.clone() };
    let mut all: Objects = HashMap::new();
    for i in 0..objects.n_children() {
        let entry = objects.child_value(i);
        let path = entry.child_value(0).str().unwrap_or_default().to_string();
        let ifaces = entry.child_value(1);
        let mut map = HashMap::new();
        for j in 0..ifaces.n_children() {
            let ie = ifaces.child_value(j);
            let name: String = ie.child_value(0).get().unwrap_or_default();
            map.insert(name, props(&ie.child_value(1)));
        }
        all.insert(path, map);
    }
    all
}

/// The loop device a block object belongs to (itself, or the table it is a partition of),
/// with its image file.
fn loop_of(all: &Objects, path: &str) -> Option<(String, PathBuf)> {
    let ifaces = all.get(path)?;
    let loop_path = if ifaces.contains_key("org.freedesktop.UDisks2.Loop") {
        path.to_string()
    } else {
        o(ifaces.get("org.freedesktop.UDisks2.Partition")?, "Table")
    };
    let lp = all.get(&loop_path)?.get("org.freedesktop.UDisks2.Loop")?;
    let file = lp.get("BackingFile").map(bytes_to_string).filter(|f| !f.is_empty())?;
    Some((loop_path, PathBuf::from(file)))
}

/// The loop device UDisks2 has set up for `file`, if any.
pub fn loop_for_file(reply: &glib::Variant, file: &Path) -> Option<String> {
    let all = objects(reply);
    all.keys().filter_map(|p| loop_of(&all, p)).find(|(_, f)| f == file).map(|(l, _)| l)
}

/// The file systems on a loop device: itself, or its partitions. (block object, mounted)
pub fn loop_filesystems(reply: &glib::Variant, loop_object: &str) -> Vec<(String, bool)> {
    let all = objects(reply);
    let mut out: Vec<(String, bool)> = all
        .iter()
        .filter(|(p, ifaces)| ifaces.contains_key("org.freedesktop.UDisks2.Filesystem") && loop_of(&all, p).is_some_and(|(l, _)| l == loop_object))
        .map(|(p, ifaces)| {
            let mounted = ifaces["org.freedesktop.UDisks2.Filesystem"].get("MountPoints").is_some_and(|m| m.n_children() > 0);
            (p.clone(), mounted)
        })
        .collect();
    out.sort();
    out
}

/// Names of disk images the system can mount itself (through a loop device): raw images of
/// a file system or a whole disk, not containers such as VHD or QCOW2.
pub fn is_mountable_image_name(name: &str) -> bool {
    const EXTS: &[&str] = &[".iso", ".img", ".ima", ".raw", ".dd", ".ntfs", ".fat", ".exfat", ".ext2", ".ext3", ".ext4", ".btrfs", ".xfs", ".udf", ".hfs", ".hfsplus", ".squashfs", ".sqsh", ".f2fs"];
    let lower = name.to_lowercase();
    EXTS.iter().any(|e| lower.len() > e.len() && lower.ends_with(e))
}

/// Reads the answer of UDisks2's `GetManagedObjects` (`(a{oa{sa{sv}}})`).
pub fn parse_udisks(reply: &glib::Variant) -> Vec<Volume> {
    let all = objects(reply);
    let mut out = Vec::new();
    for (path, ifaces) in &all {
        let Some(block) = ifaces.get("org.freedesktop.UDisks2.Block") else { continue };
        let usage = s(block, "IdUsage");
        let fs = ifaces.get("org.freedesktop.UDisks2.Filesystem");
        // A partition whose contents nothing on this machine recognises is listed too, to be opened
        // through failBrauwser's own readers (README: *Drives this computer cannot mount*); an extended
        // partition's container and a disk's partition table are not.
        let unknown = usage.is_empty()
            && ifaces.get("org.freedesktop.UDisks2.Partition").is_some_and(|p| !b(p, "IsContainer"))
            && !ifaces.contains_key("org.freedesktop.UDisks2.PartitionTable");
        if usage != "filesystem" && usage != "crypto" && !unknown {
            continue;
        }
        let mount_points: Vec<PathBuf> = fs
            .and_then(|f| f.get("MountPoints"))
            .map(|mp| (0..mp.n_children()).map(|i| PathBuf::from(bytes_to_string(&mp.child_value(i)))).filter(|p| !p.as_os_str().is_empty()).collect())
            .unwrap_or_default();
        // Hidden by policy (EFI partitions, recovery…): still shown while mounted.
        if b(block, "HintIgnore") && mount_points.is_empty() {
            continue;
        }
        // The contents of an unlocked container are on the container's drive.
        let crypto_backing = Some(o(block, "CryptoBackingDevice")).filter(|b| !b.is_empty() && b != "/").unwrap_or_default();
        let mut drive_object = o(block, "Drive");
        if (drive_object.is_empty() || drive_object == "/") && !crypto_backing.is_empty() {
            drive_object = all.get(&crypto_backing).and_then(|b| b.get("org.freedesktop.UDisks2.Block")).map(|b| o(b, "Drive")).unwrap_or_default();
        }
        let drive = all.get(&drive_object).and_then(|d| d.get("org.freedesktop.UDisks2.Drive"));
        let empty = Props::new();
        let d = drive.unwrap_or(&empty);
        let part = ifaces.get("org.freedesktop.UDisks2.Partition").unwrap_or(&empty);
        let cleartext = ifaces.get("org.freedesktop.UDisks2.Encrypted").map(|e| o(e, "CleartextDevice")).unwrap_or_default();
        let lvm_inside = all.get(&cleartext).and_then(|c| c.get("org.freedesktop.UDisks2.Block")).is_some_and(|c| s(c, "IdType") == crate::lvm::PV_TYPE);
        let (drive_name, removable, usb, optical, ejectable) = match drive {
            Some(d) => {
                let name = [s(d, "Vendor"), s(d, "Model")].iter().filter(|x| !x.is_empty()).cloned().collect::<Vec<_>>().join(" ");
                let media: String = s(d, "Media");
                (name, b(d, "Removable") || b(d, "MediaRemovable"), s(d, "ConnectionBus") == "usb", b(d, "Optical") || media.starts_with("optical"), b(d, "Ejectable"))
            }
            None => (String::new(), false, false, false, false),
        };
        // Loop devices only matter while something is mounted from them.
        let device = block.get("PreferredDevice").or_else(|| block.get("Device")).map(bytes_to_string).unwrap_or_default();
        if device.starts_with("/dev/loop") && mount_points.is_empty() {
            continue;
        }
        let (loop_object, backing_file) = loop_of(&all, path).map(|(l, f)| (l, Some(f))).unwrap_or_default();
        out.push(Volume {
            device,
            label: s(block, "IdLabel"),
            fs_type: s(block, "IdType"),
            size: u(block, "Size"),
            mount_points,
            drive_name,
            removable,
            usb,
            optical,
            ejectable,
            block_object: path.clone(),
            drive_object,
            mountable: fs.is_some(),
            system: b(block, "HintSystem"),
            unlocked: !cleartext.is_empty() && cleartext != "/",
            crypto_backing,
            lvm_inside,
            lvm_backing: String::new(),
            uuid: s(block, "IdUUID"),
            fs_version: s(block, "IdVersion"),
            read_only: b(block, "ReadOnly"),
            partition_number: n(part, "Number"),
            partition_name: s(part, "Name"),
            partition_type: s(part, "Type"),
            serial: s(d, "Serial"),
            revision: s(d, "Revision"),
            backing_file,
            loop_object,
            share_uri: String::new(),
            bus: s(d, "ConnectionBus"),
            rotation_rate: if drive.is_some() { i(d, "RotationRate") } else { -1 },
            drive_size: u(d, "Size"),
            protocol: String::new(),
            // UDisks2 names no file systems a volume could be formatted to, and the `mkfs.<type>`
            // programs a distribution carries are not asked here: the list stays empty (README:
            // *Formatting a volume*, recorded as unverified in docs\TOOL-STARTS.md).
            supported_file_systems: Vec::new(),
            network: false,
            // What a volume's own files say about it is read of the mounted folder, not of UDisks2, so it is
            // filled in where the listing gathers the volumes (README: *Device icons*).
            pinned_name: String::new(),
            picture_file: None,
        });
    }
    sort_volumes(&mut out);
    out
}

/// Puts the LVM volumes failBrauwser opened from an unlocked, removable container on the
/// container's drive (UDisks2 sees them as volumes of no drive, belonging to the system).
pub fn link_lvm_volumes(vols: &mut [Volume], sys: &Path) {
    let containers: Vec<(String, String)> = vols.iter().filter(|v| v.lvm_inside && v.unlocked && !v.system).map(|v| (v.block_object.clone(), v.device.clone())).collect();
    if containers.is_empty() {
        return;
    }
    let devices: Vec<String> = vols.iter().map(|v| v.device.clone()).collect();
    let found = crate::lvm::lvm_containers(sys, &devices, &containers);
    for (i, obj) in found.into_iter().enumerate() {
        let Some(obj) = obj else { continue };
        let Some(c) = vols.iter().find(|v| v.block_object == obj).cloned() else { continue };
        let v = &mut vols[i];
        v.lvm_backing = obj;
        v.system = false;
        v.drive_object = c.drive_object;
        v.drive_name = c.drive_name;
        v.removable = c.removable;
        v.usb = c.usb;
        v.ejectable = c.ejectable;
        v.bus = c.bus;
        v.serial = c.serial;
        v.revision = c.revision;
        v.rotation_rate = c.rotation_rate;
        v.drive_size = c.drive_size;
    }
}

/// Fixed first (root first), then removable; by device name within.
pub fn sort_volumes(v: &mut [Volume]) {
    v.sort_by(|a, b| {
        let root = |x: &Volume| !x.mount_points.iter().any(|m| m == Path::new("/"));
        (root(a), a.removable || a.usb, &a.device).cmp(&(root(b), b.removable || b.usb, &b.device))
    });
}

/// Unescapes the octal escapes of /proc/self/mountinfo ("\040" is a space).
pub(crate) fn unescape_mount(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' && i + 3 < b.len() && b[i + 1..i + 4].iter().all(|c| (b'0'..=b'7').contains(c)) {
            out.push(((b[i + 1] - b'0') << 6) | ((b[i + 2] - b'0') << 3) | (b[i + 3] - b'0'));
            i += 4;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Volumes from the mount table (without UDisks2): real block devices only.
pub fn parse_mountinfo(text: &str) -> Vec<Volume> {
    let mut by_dev: HashMap<String, Volume> = HashMap::new();
    for line in text.lines() {
        let Some((left, right)) = line.split_once(" - ") else { continue };
        let l: Vec<&str> = left.split(' ').collect();
        let r: Vec<&str> = right.split(' ').collect();
        if l.len() < 5 || r.len() < 2 {
            continue;
        }
        let (mount, fs_type, source) = (unescape_mount(l[4]), r[0], unescape_mount(r[1]));
        if !source.starts_with("/dev/") || source.starts_with("/dev/loop") {
            continue;
        }
        let v = by_dev.entry(source.clone()).or_insert_with(|| Volume {
            device: source.clone(),
            fs_type: fs_type.to_string(),
            mountable: true,
            rotation_rate: -1,
            ..Default::default()
        });
        v.mount_points.push(PathBuf::from(mount));
    }
    let mut v: Vec<Volume> = by_dev.into_values().collect();
    for vol in &mut v {
        vol.mount_points.sort_by_key(|p| p.as_os_str().len());
    }
    sort_volumes(&mut v);
    v
}

/// Mount options of a mount point, as the kernel reports them ("rw,relatime,…").
pub fn mount_options_in(text: &str, mount_point: &Path) -> Option<String> {
    for line in text.lines() {
        let Some((left, right)) = line.split_once(" - ") else { continue };
        let l: Vec<&str> = left.split(' ').collect();
        let r: Vec<&str> = right.split(' ').collect();
        if l.len() < 6 || r.len() < 3 || Path::new(&unescape_mount(l[4])) != mount_point {
            continue;
        }
        let mut opts: Vec<&str> = l[5].split(',').collect();
        for o in r[2].split(',') {
            if !opts.contains(&o) {
                opts.push(o);
            }
        }
        return Some(opts.join(","));
    }
    None
}

pub fn mount_options(mount_point: &Path) -> Option<String> {
    std::fs::read_to_string("/proc/self/mountinfo").ok().and_then(|t| mount_options_in(&t, mount_point))
}

/// A readable name for a GPT type GUID or MBR type code, the raw value in brackets.
pub fn partition_type_name(t: &str) -> String {
    let name = match t.to_ascii_lowercase().as_str() {
        "c12a7328-f81f-11d2-ba4b-00a0c93ec93b" | "0xef" => "EFI system partition",
        "0fc63daf-8483-4772-8e79-3d69d8477de4" | "0x83" => "Linux file system",
        "4f68bce3-e8cd-4db1-96e7-fbcaf984b709" => "Linux root (x86-64)",
        "b921b045-1df0-41c3-af44-4c6f280d3fae" => "Linux root (ARM64)",
        "933ac7e1-2eb4-4f13-b844-0e14e2aef915" => "Linux home",
        "0657fd6d-a4ab-43c4-84e5-0933c84b4f4f" | "0x82" => "Linux swap",
        "e6d6d379-f507-44c2-a23c-238f2a3df928" | "0x8e" => "Linux LVM",
        "a19d880f-05fc-4d3b-a006-743f0f84911e" | "0xfd" => "Linux RAID",
        "ca7d7ccb-63ed-4c53-861c-1742536059cc" => "Linux LUKS",
        "bc13c2ff-59e6-4262-a352-b275fd6f7172" => "Linux extended boot",
        "ebd0a0a2-b9e5-4433-87c0-68b6b72699c7" => "Basic data (Windows)",
        "e3c9e316-0b5c-4db8-817d-f92df00215ae" => "Microsoft reserved",
        "de94bba4-06d1-4d40-a16a-bfd50179d6ac" => "Windows recovery",
        "21686148-6449-6e6f-744e-656564454649" => "BIOS boot",
        "0x07" => "NTFS / exFAT",
        "0x0b" | "0x0c" => "FAT32",
        "0x0e" | "0x06" => "FAT16",
        "0x05" | "0x0f" => "Extended partition",
        _ => return t.to_string(),
    };
    format!("{name} ({t})")
}

/// What kind of drive, in words: "USB drive", "SSD", "Hard disk (7200 rpm)", …
pub fn drive_kind(v: &Volume) -> String {
    if let Some(kind) = v.device_kind() {
        kind.describe().into()
    } else if v.optical {
        "Optical drive".into()
    } else if v.usb {
        "USB drive".into()
    } else if v.bus == "sdio" || v.bus == "mmc" {
        "Memory card".into()
    } else if v.removable {
        "Removable drive".into()
    } else if v.rotation_rate == 0 || v.device.starts_with("/dev/nvme") {
        "Solid state drive".into()
    } else if v.rotation_rate > 0 {
        format!("Hard disk ({} rpm)", v.rotation_rate)
    } else {
        String::new()
    }
}

pub fn read_mountinfo() -> Vec<Volume> {
    std::fs::read_to_string("/proc/self/mountinfo").map(|t| parse_mountinfo(&t)).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Given a UDisks2 call that may show polkit's password prompt, when a person takes longer than
    /// D-Bus's default 25 s to type it, then the call still waits for them: measured 2026-11-30, an
    /// `OpenDevice` with the default timeout answered "Timeout was reached" while the prompt was open.
    #[test]
    fn a_call_that_asks_for_a_password_waits_for_the_person() {
        assert_eq!(AUTH_TIMEOUT_MS, i32::MAX, "G_MAXINT is GDBus's \"no timeout\"; -1 would be the 25 s default");
    }

    #[test]
    fn mountinfo_real_devices_only() {
        let text = "\
22 1 259:2 / / rw,relatime shared:1 - ext4 /dev/nvme0n1p2 rw
23 22 259:1 / /boot rw - vfat /dev/nvme0n1p1 rw
24 22 0:21 / /proc rw - proc proc rw
25 22 8:17 / /run/media/me/My\\040Stick rw - exfat /dev/sdb1 rw
26 22 7:0 / /snap/x rw - squashfs /dev/loop0 ro
27 22 259:2 /home /bind rw - ext4 /dev/nvme0n1p2 rw
";
        let v = parse_mountinfo(text);
        assert_eq!(v.len(), 3);
        assert_eq!(v[0].device, "/dev/nvme0n1p2");
        assert_eq!(v[0].mount_points, vec![PathBuf::from("/"), PathBuf::from("/bind")]);
        assert!(v.iter().any(|x| x.mount_points == vec![PathBuf::from("/run/media/me/My Stick")]));
    }

    #[test]
    fn udisks_reply_is_parsed() {
        let text = "({objectpath '/org/freedesktop/UDisks2/block_devices/sdb1': {'org.freedesktop.UDisks2.Block': {'Device': <b'/dev/sdb1'>, 'IdLabel': <'STICK'>, 'IdType': <'vfat'>, 'IdUsage': <'filesystem'>, 'Size': <uint64 8000000000>, 'HintIgnore': <false>, 'HintSystem': <false>, 'Drive': <objectpath '/org/freedesktop/UDisks2/drives/SanDisk'>}, 'org.freedesktop.UDisks2.Filesystem': {'MountPoints': <[b'/run/media/me/STICK']>}}, objectpath '/org/freedesktop/UDisks2/drives/SanDisk': {'org.freedesktop.UDisks2.Drive': {'Vendor': <'SanDisk'>, 'Model': <'Ultra'>, 'Removable': <true>, 'ConnectionBus': <'usb'>, 'Ejectable': <true>, 'Optical': <false>, 'Media': <''>}}, objectpath '/org/freedesktop/UDisks2/block_devices/sda': {'org.freedesktop.UDisks2.Block': {'Device': <b'/dev/sda'>, 'IdUsage': <''>, 'HintIgnore': <false>}}, objectpath '/org/freedesktop/UDisks2/block_devices/loop0': {'org.freedesktop.UDisks2.Block': {'Device': <b'/dev/loop0'>, 'IdUsage': <'filesystem'>, 'HintIgnore': <false>}, 'org.freedesktop.UDisks2.Filesystem': {'MountPoints': <@aay []>}}},)";
        let v = glib::Variant::parse(Some(glib::VariantTy::new("(a{oa{sa{sv}}})").unwrap()), text).unwrap();
        let vols = parse_udisks(&v);
        assert_eq!(vols.len(), 1);
        let s = &vols[0];
        assert_eq!(s.device, "/dev/sdb1");
        assert_eq!(s.title(), "STICK");
        assert_eq!(s.mount_points, vec![PathBuf::from("/run/media/me/STICK")]);
        assert!(s.usb && s.removable && s.ejectable && s.mountable);
        assert_eq!(s.drive_name, "SanDisk Ultra");
        assert_eq!(s.icon_names()[0], "drive-removable-media-usb");
        assert_eq!(drive_kind(s), "USB drive");
    }

    #[test]
    fn partitions_nothing_recognises_are_listed_to_be_opened_unmounted() {
        // Given a stick with a partition blkid knows nothing about, an extended partition's container,
        // and a disk with only its partition table.
        let text = "({objectpath '/o/b/sdc1': {'org.freedesktop.UDisks2.Block': {'Device': <b'/dev/sdc1'>, 'IdUsage': <''>, 'IdType': <''>, 'Size': <uint64 4000000000>, 'HintIgnore': <false>, 'Drive': <objectpath '/o/d/stick'>}, 'org.freedesktop.UDisks2.Partition': {'Number': <uint32 1>, 'IsContainer': <false>, 'Type': <'0xaf'>}}, \
            objectpath '/o/b/sdc2': {'org.freedesktop.UDisks2.Block': {'Device': <b'/dev/sdc2'>, 'IdUsage': <''>, 'HintIgnore': <false>, 'Drive': <objectpath '/o/d/stick'>}, 'org.freedesktop.UDisks2.Partition': {'Number': <uint32 2>, 'IsContainer': <true>, 'Type': <'0x05'>}}, \
            objectpath '/o/b/sdc': {'org.freedesktop.UDisks2.Block': {'Device': <b'/dev/sdc'>, 'IdUsage': <''>, 'HintIgnore': <false>, 'Drive': <objectpath '/o/d/stick'>}, 'org.freedesktop.UDisks2.PartitionTable': {'Type': <'dos'>}}, \
            objectpath '/o/d/stick': {'org.freedesktop.UDisks2.Drive': {'Vendor': <'Kingston'>, 'Model': <'DT'>, 'Removable': <true>, 'ConnectionBus': <'usb'>, 'Ejectable': <true>}}},)";
        let v = glib::Variant::parse(Some(glib::VariantTy::new("(a{oa{sa{sv}}})").unwrap()), text).unwrap();
        // When the volumes are read, then only the unknown partition is there, unmountable, offered to the readers.
        let vols = parse_udisks(&v);
        assert_eq!(vols.iter().map(|v| v.device.as_str()).collect::<Vec<_>>(), vec!["/dev/sdc1"]);
        assert!(!vols[0].mountable && vols[0].fs_type.is_empty());
        assert!(crate::blockdev::opens_unmounted(&vols[0]));
        assert_eq!(user_volumes(&vols, Path::new("/home/me")).len(), 1, "the side panel lists it");
    }

    #[test]
    fn udisks_details_are_read() {
        let text = "({objectpath '/o/b/nvme0n1p2': {'org.freedesktop.UDisks2.Block': {'Device': <b'/dev/nvme0n1p2'>, 'IdUsage': <'filesystem'>, 'IdType': <'ext4'>, 'IdVersion': <'1.0'>, 'IdUUID': <'abcd-1234'>, 'ReadOnly': <false>, 'HintIgnore': <false>, 'Drive': <objectpath '/o/d/ssd'>}, 'org.freedesktop.UDisks2.Filesystem': {'MountPoints': <[b'/']>}, 'org.freedesktop.UDisks2.Partition': {'Number': <uint32 2>, 'Name': <'root'>, 'Type': <'0fc63daf-8483-4772-8e79-3d69d8477de4'>}}, objectpath '/o/d/ssd': {'org.freedesktop.UDisks2.Drive': {'Model': <'Samsung SSD'>, 'Serial': <'S4GV'>, 'Revision': <'1B4Q'>, 'ConnectionBus': <''>, 'RotationRate': <0>, 'Size': <uint64 256060514304>}}},)";
        let v = glib::Variant::parse(Some(glib::VariantTy::new("(a{oa{sa{sv}}})").unwrap()), text).unwrap();
        let vol = &parse_udisks(&v)[0];
        assert_eq!((vol.uuid.as_str(), vol.fs_version.as_str()), ("abcd-1234", "1.0"));
        assert_eq!((vol.partition_number, vol.partition_name.as_str()), (2, "root"));
        assert_eq!((vol.serial.as_str(), vol.revision.as_str()), ("S4GV", "1B4Q"));
        assert_eq!(vol.drive_size, 256060514304);
        assert_eq!(drive_kind(vol), "Solid state drive");
    }

    #[test]
    fn mount_options_merge_both_lists() {
        let text = "22 1 259:2 / / rw,relatime shared:1 - ext4 /dev/nvme0n1p2 rw,errors=remount-ro\n25 22 8:17 / /run/media/me/My\\040Stick rw,nosuid,nodev - exfat /dev/sdb1 rw,uid=1000\n".replace("\\n", "\n");
        assert_eq!(mount_options_in(&text, Path::new("/")).as_deref(), Some("rw,relatime,errors=remount-ro"));
        assert_eq!(mount_options_in(&text, Path::new("/run/media/me/My Stick")).as_deref(), Some("rw,nosuid,nodev,uid=1000"));
        assert!(mount_options_in(&text, Path::new("/nope")).is_none());
        assert_eq!(partition_type_name("C12A7328-F81F-11D2-BA4B-00A0C93EC93B"), "EFI system partition (C12A7328-F81F-11D2-BA4B-00A0C93EC93B)");
        assert_eq!(partition_type_name("0x83"), "Linux file system (0x83)");
        assert_eq!(partition_type_name("unknown"), "unknown");
        let hdd = Volume { rotation_rate: 7200, ..Default::default() };
        assert_eq!(drive_kind(&hdd), "Hard disk (7200 rpm)");
    }

    #[test]
    fn unlocked_containers_are_known() {
        let text = "({objectpath '/o/b/sda2': {'org.freedesktop.UDisks2.Block': {'Device': <b'/dev/sda2'>, 'IdUsage': <'crypto'>, 'IdType': <'crypto_LUKS'>, 'HintIgnore': <false>}, 'org.freedesktop.UDisks2.Encrypted': {'CleartextDevice': <objectpath '/o/b/dm_2d0'>}}, objectpath '/o/b/sdb1': {'org.freedesktop.UDisks2.Block': {'Device': <b'/dev/sdb1'>, 'IdUsage': <'crypto'>, 'IdType': <'crypto_LUKS'>, 'HintIgnore': <false>}, 'org.freedesktop.UDisks2.Encrypted': {'CleartextDevice': <objectpath '/'>}}},)";
        let v = glib::Variant::parse(Some(glib::VariantTy::new("(a{oa{sa{sv}}})").unwrap()), text).unwrap();
        let vols = parse_udisks(&v);
        let unlocked = |dev: &str| vols.iter().find(|v| v.device == dev).unwrap().unlocked;
        assert!(unlocked("/dev/sda2"));
        assert!(!unlocked("/dev/sdb1"));
        assert!(!vols.iter().any(|v| v.lvm_inside));
    }

    #[test]
    fn lvm_inside_an_unlocked_container() {
        // The contents are an LVM physical volume: no file system of their own (not listed).
        let text = "({objectpath '/o/b/sda2': {'org.freedesktop.UDisks2.Block': {'Device': <b'/dev/sda2'>, 'IdUsage': <'crypto'>, 'IdType': <'crypto_LUKS'>, 'HintIgnore': <false>}, 'org.freedesktop.UDisks2.Encrypted': {'CleartextDevice': <objectpath '/o/b/dm_2d3'>}}, objectpath '/o/b/dm_2d3': {'org.freedesktop.UDisks2.Block': {'Device': <b'/dev/dm-3'>, 'IdUsage': <'raid'>, 'IdType': <'LVM2_member'>, 'HintIgnore': <false>, 'CryptoBackingDevice': <objectpath '/o/b/sda2'>}}},)";
        let v = glib::Variant::parse(Some(glib::VariantTy::new("(a{oa{sa{sv}}})").unwrap()), text).unwrap();
        let vols = parse_udisks(&v);
        assert_eq!(vols.len(), 1);
        assert!(vols[0].unlocked && vols[0].lvm_inside);
    }

    #[test]
    fn an_unlocked_stick_is_on_its_drive() {
        // A LUKS stick: the container on the USB drive, its contents a mapper device that
        // UDisks2 puts on no drive.
        let text = "({objectpath '/o/b/sdb1': {'org.freedesktop.UDisks2.Block': {'Device': <b'/dev/sdb1'>, 'IdUsage': <'crypto'>, 'IdType': <'crypto_LUKS'>, 'HintIgnore': <false>, 'Drive': <objectpath '/o/d/stick'>}, 'org.freedesktop.UDisks2.Encrypted': {'CleartextDevice': <objectpath '/o/b/dm_2d1'>}}, objectpath '/o/b/dm_2d1': {'org.freedesktop.UDisks2.Block': {'Device': <b'/dev/dm-1'>, 'IdUsage': <'filesystem'>, 'IdType': <'ext4'>, 'IdLabel': <'Vault'>, 'HintIgnore': <false>, 'Drive': <objectpath '/'>, 'CryptoBackingDevice': <objectpath '/o/b/sdb1'>}, 'org.freedesktop.UDisks2.Filesystem': {'MountPoints': <[b'/run/media/me/Vault']>}}, objectpath '/o/d/stick': {'org.freedesktop.UDisks2.Drive': {'Vendor': <'Kingston'>, 'Model': <'DataTraveler'>, 'Removable': <true>, 'ConnectionBus': <'usb'>, 'Ejectable': <true>}}, objectpath '/o/b/sdc1': {'org.freedesktop.UDisks2.Block': {'Device': <b'/dev/sdc1'>, 'IdUsage': <'crypto'>, 'IdType': <'crypto_LUKS'>, 'HintIgnore': <false>, 'Drive': <objectpath '/o/d/stick'>}, 'org.freedesktop.UDisks2.Encrypted': {'CleartextDevice': <objectpath '/'>}}},)";
        let v = glib::Variant::parse(Some(glib::VariantTy::new("(a{oa{sa{sv}}})").unwrap()), text).unwrap();
        let vols = parse_udisks(&v);
        let vault = vols.iter().find(|v| v.device == "/dev/dm-1").unwrap();
        assert_eq!((vault.drive_object.as_str(), vault.drive_name.as_str()), ("/o/d/stick", "Kingston DataTraveler"));
        assert!(vault.usb && vault.removable && vault.ejectable);
        assert_eq!(vault.crypto_backing, "/o/b/sdb1");
        assert!(!vault.is_locked());
        assert!(vols.iter().find(|v| v.device == "/dev/sdc1").unwrap().is_locked());
        assert!(!vols.iter().find(|v| v.device == "/dev/sdb1").unwrap().is_locked());
        // The side panel shows the contents and the locked one, not the open container.
        assert_eq!(user_volumes(&vols, Path::new("/home/me")).iter().map(|v| v.device.as_str()).collect::<Vec<_>>().len(), 2);
    }

    fn mounted(device: &str, at: &[&str]) -> Volume {
        Volume { device: device.into(), mount_points: at.iter().map(PathBuf::from).collect(), mountable: true, ..Default::default() }
    }

    fn shown(all: &[Volume]) -> Vec<String> {
        user_volumes(all, Path::new("/home/me")).iter().map(|v| v.device.clone()).collect()
    }

    #[test]
    fn the_side_panel_shows_the_users_volumes() {
        let efi = Volume { device: "/dev/nvme0n1p1".into(), partition_type: "C12A7328-F81F-11D2-BA4B-00A0C93EC93B".into(), ..Default::default() };
        let swap = Volume { device: "/dev/nvme0n1p3".into(), partition_type: "0x82".into(), ..Default::default() };
        let windows = Volume { device: "/dev/sda1".into(), partition_type: "ebd0a0a2-b9e5-4433-87c0-68b6b72699c7".into(), ..Default::default() };
        let container = Volume { device: "/dev/nvme0n1p2".into(), fs_type: "crypto_LUKS".into(), unlocked: true, system: true, lvm_inside: true, ..Default::default() };
        // A USB disk with LVM inside: listed while its volumes are not open, then they are.
        let usb_lvm = Volume { device: "/dev/sde2".into(), fs_type: "crypto_LUKS".into(), unlocked: true, lvm_inside: true, block_object: "/o/sde2".into(), ..Default::default() };
        assert_eq!(shown(std::slice::from_ref(&usb_lvm)), ["/dev/sde2"]);
        let opened = Volume { lvm_backing: "/o/sde2".into(), ..mounted("/dev/dm-7", &["/run/media/me/root"]) };
        assert_eq!(shown(&[usb_lvm, opened]), ["/dev/dm-7"]);
        let locked = Volume { device: "/dev/sdc1".into(), fs_type: "crypto_LUKS".into(), ..Default::default() };
        let phone = Volume { device: "mtp://Pixel/".into(), protocol: "mtp".into(), label: "Internal shared storage".into(), mount_points: vec!["/run/user/1000/gvfs/mtp:host=Pixel/Internal shared storage".into()], ..Default::default() };
        let all = vec![
            mounted("/dev/mapper/root", &["/"]),
            mounted("/dev/mapper/home", &["/home"]),
            mounted("/dev/nvme0n1p1", &["/boot"]),
            mounted("/dev/sdb1", &["/run/media/me/STICK"]),
            mounted("/dev/mapper/veracrypt1", &["/home/me/Downloads"]),
            mounted("/dev/sdd1", &["/boot/efi"]),
            mounted("/dev/loop3", &["/snap/core/1"]),
            efi.clone(),
            swap,
            windows,
            container,
            locked,
            phone,
        ];
        // `/` stays out: the home folder has a volume of its own.
        assert_eq!(shown(&all), ["/dev/mapper/home", "/dev/sdb1", "/dev/mapper/veracrypt1", "/dev/sda1", "/dev/sdc1", "mtp://Pixel/"]);
        // Without one, `/` is where the user's files are.
        let plain = vec![mounted("/dev/sda2", &["/"]), mounted("/dev/sda1", &["/boot/efi"]), efi];
        assert_eq!(shown(&plain), ["/dev/sda2"]);
        // One btrfs volume mounted on `/` and `/home`: shown as the home volume.
        let btrfs = user_volumes(&[mounted("/dev/sda2", &["/", "/home"])], Path::new("/home/me"));
        assert_eq!(btrfs[0].mount_points, vec![PathBuf::from("/home")]);
        assert_eq!(btrfs[0].title(), "Home");
        assert!(is_system_mount(Path::new("/boot/efi")) && !is_system_mount(Path::new("/bootleg")));
    }

    #[test]
    fn volumes_are_named_after_their_folder() {
        let v = |at: &str| Volume { size: 32_000_000_000, drive_name: "Kingston".into(), ..mounted("/dev/sdc1", &[at]) };
        assert_eq!(v("/home").title(), "Home");
        assert_eq!(v("/home/me/Downloads").title(), "Downloads");
        assert_eq!(v("/mnt/data").title(), "data");
        // Mounted automatically: the folder is just a stand-in (often the UUID).
        assert_eq!(v("/run/media/me/1234-ABCD").title(), "32.0 GB Kingston");
        let labelled = Volume { label: "STICK".into(), ..v("/mnt/data") };
        assert_eq!(labelled.title(), "STICK");
        let phone = Volume { protocol: "mtp".into(), drive_name: "Pixel 7".into(), label: "SD card".into(), ..Default::default() };
        assert_eq!((phone.title(), drive_kind(&phone)), ("Pixel 7".to_string(), "Phone or tablet (MTP)".to_string()));
    }

    #[test]
    fn mounted_images() {
        // backup.ntfs mounted whole; disk.img with two partitions, one of them mounted.
        let text = "({objectpath '/o/b/loop3': {'org.freedesktop.UDisks2.Block': {'Device': <b'/dev/loop3'>, 'IdUsage': <'filesystem'>, 'IdType': <'ntfs'>, 'IdLabel': <''>, 'Size': <uint64 6000000>, 'HintIgnore': <false>, 'Drive': <objectpath '/'>}, 'org.freedesktop.UDisks2.Filesystem': {'MountPoints': <[b'/run/media/me/A9C1']>}, 'org.freedesktop.UDisks2.Loop': {'BackingFile': <b'/home/me/backup.ntfs'>}}, \
            objectpath '/o/b/loop4': {'org.freedesktop.UDisks2.Block': {'Device': <b'/dev/loop4'>, 'IdUsage': <''>, 'HintIgnore': <false>}, 'org.freedesktop.UDisks2.Loop': {'BackingFile': <b'/home/me/disk.img'>}, 'org.freedesktop.UDisks2.PartitionTable': {'Type': <'gpt'>}}, \
            objectpath '/o/b/loop4p1': {'org.freedesktop.UDisks2.Block': {'Device': <b'/dev/loop4p1'>, 'IdUsage': <'filesystem'>, 'IdType': <'vfat'>, 'IdLabel': <'BOOT'>, 'HintIgnore': <false>}, 'org.freedesktop.UDisks2.Filesystem': {'MountPoints': <[b'/run/media/me/BOOT']>}, 'org.freedesktop.UDisks2.Partition': {'Number': <uint32 1>, 'Table': <objectpath '/o/b/loop4'>}}, \
            objectpath '/o/b/loop4p2': {'org.freedesktop.UDisks2.Block': {'Device': <b'/dev/loop4p2'>, 'IdUsage': <'filesystem'>, 'IdType': <'ext4'>, 'IdLabel': <''>, 'HintIgnore': <false>}, 'org.freedesktop.UDisks2.Filesystem': {'MountPoints': <@aay []>}, 'org.freedesktop.UDisks2.Partition': {'Number': <uint32 2>, 'Table': <objectpath '/o/b/loop4'>}}},)";
        let v = glib::Variant::parse(Some(glib::VariantTy::new("(a{oa{sa{sv}}})").unwrap()), text).unwrap();
        let vols = parse_udisks(&v);
        let ntfs = vols.iter().find(|x| x.device == "/dev/loop3").unwrap();
        assert_eq!(ntfs.title(), "backup.ntfs");
        assert_eq!(ntfs.loop_object, "/o/b/loop3");
        let boot = vols.iter().find(|x| x.device == "/dev/loop4p1").unwrap();
        assert_eq!(boot.title(), "BOOT (disk.img)");
        assert_eq!(boot.backing_file.as_deref(), Some(Path::new("/home/me/disk.img")));
        assert_eq!(boot.loop_object, "/o/b/loop4");
        // The unmounted partition of a loop device stays out of the list.
        assert!(!vols.iter().any(|x| x.device == "/dev/loop4p2"));
        assert_eq!(loop_for_file(&v, Path::new("/home/me/disk.img")).as_deref(), Some("/o/b/loop4"));
        assert_eq!(loop_for_file(&v, Path::new("/home/me/other.img")), None);
        assert_eq!(loop_filesystems(&v, "/o/b/loop4"), vec![("/o/b/loop4p1".to_string(), true), ("/o/b/loop4p2".to_string(), false)]);
        assert_eq!(loop_filesystems(&v, "/o/b/loop3"), vec![("/o/b/loop3".to_string(), true)]);
        assert!(is_mountable_image_name("Ubuntu.ISO") && is_mountable_image_name("backup.ntfs") && is_mountable_image_name("sd.img"));
        assert!(!is_mountable_image_name("disk.vhdx") && !is_mountable_image_name(".iso") && !is_mountable_image_name("a.zip"));
    }

    #[test]
    fn titles_and_usage() {
        let mut v = Volume { device: "/dev/sdc1".into(), size: 32_000_000_000, drive_name: "Kingston".into(), ..Default::default() };
        assert_eq!(v.title(), "32.0 GB Kingston");
        v.mount_points = vec!["/".into()];
        assert_eq!(v.title(), "File System");
        let u = usage(Path::new("/")).unwrap();
        assert!(u.total > 0 && u.used <= u.total);
        assert!((0.0..=1.0).contains(&u.fraction()));
        assert!(usage(Path::new("/definitely/not/mounted")).is_none());
    }

    /// A volume whose own files pin a long name is listed by that name, ahead of the label the file system
    /// carries, the folder it is mounted on and the image file a mounted image is called by (README:
    /// *Device icons*).
    #[test]
    fn a_pinned_name_is_the_name_a_volume_is_listed_by() {
        let pin = "Samsung 64 GB Family Pictures";
        for (what, mut v) in [
            ("the label it carries", Volume { label: "Samsung 64".into(), ..Default::default() }),
            ("the folder it is mounted on", Volume { mount_points: vec![PathBuf::from("/mnt/samsung-stick")], ..Default::default() }),
            ("the image file it is called by", Volume { backing_file: Some(PathBuf::from("/images/stick.img")), ..Default::default() }),
        ] {
            assert_ne!(v.title(), pin, "{what} alone already reads as the pinned name, so the test would say nothing");
            v.pinned_name = pin.into();
            assert_eq!(v.title(), pin, "the volume is still named by {what} and not by the name its own files pin");
        }
    }
}
