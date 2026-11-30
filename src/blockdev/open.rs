//! Opening a device for the helper (README: *Drives this computer cannot mount*). On Linux: directly
//! where this account may, else through UDisks2's `OpenDevice` (polkit asks), else through
//! `failbrauwser --open-device` run by pkexec, which opens the device as the administrator and hands
//! the open file back over its standard output (a Unix socket, `SCM_RIGHTS`). On Windows: directly
//! where this instance is elevated, else through the same option run elevated (the UAC prompt),
//! which duplicates its handle into this process. Whatever the route, the administrator only ever
//! opens the device; no file system code runs with its rights.

use crate::archive::client::DeviceFile;
use std::path::Path;

/// The option that starts the privileged opening.
pub const ARG: &str = "--open-device";

/// Opens the device at `path` read-write where it can be, read-only otherwise. Blocks, and may wait
/// for a password prompt: call it from a worker thread.
pub fn open(path: &Path) -> Result<DeviceFile, String> {
    #[cfg(unix)]
    {
        if let Some(d) = direct(path)? {
            return Ok(d);
        }
        if let Some(d) = udisks(path)? {
            return Ok(d);
        }
        let exe = std::env::current_exe().map_err(|e| format!("failBrauwser cannot name its own file: {e}"))?;
        privileged(&exe, path)
    }
    #[cfg(windows)]
    {
        win::open(path)
    }
    #[cfg(not(any(unix, windows)))]
    {
        Err(format!("{} cannot be opened on this system.", path.display()))
    }
}

/// Whether a request for writing should also ask for an exclusive open: a block device is claimed so
/// nothing mounts it while failBrauwser has it (a plain file has no such claim).
#[cfg(unix)]
fn exclusive(path: &Path) -> bool {
    use std::os::unix::fs::FileTypeExt;
    std::fs::metadata(path).is_ok_and(|m| m.file_type().is_block_device())
}

/// The size of an open device or file: where its end is (a block device's metadata says 0).
#[cfg(unix)]
fn size_of(file: &std::fs::File) -> Result<u64, String> {
    use std::os::fd::AsRawFd;
    // SAFETY: a plain call on a descriptor this function's caller owns.
    let end = unsafe { libc::lseek(file.as_raw_fd(), 0, libc::SEEK_END) };
    if end < 0 {
        return Err(format!("its size cannot be read: {}", std::io::Error::last_os_error()));
    }
    // SAFETY: as above; the helper reads at offsets, but the position is put back all the same.
    unsafe { libc::lseek(file.as_raw_fd(), 0, libc::SEEK_SET) };
    Ok(end as u64)
}

#[cfg(unix)]
fn device_file(path: &Path, file: std::fs::File, writable: bool) -> Result<DeviceFile, String> {
    let size = size_of(&file).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(DeviceFile { path: path.to_path_buf(), file, size, writable })
}

/// Opens the device as this account, read-write (exclusively for a block device) and else
/// read-only. `None` where this account may not open it at all.
#[cfg(unix)]
pub fn direct(path: &Path) -> Result<Option<DeviceFile>, String> {
    match open_as_this_account(path) {
        Ok((file, writable)) => device_file(path, file, writable).map(Some),
        Err(e) if matches!(e.raw_os_error(), Some(libc::EACCES) | Some(libc::EPERM)) => Ok(None),
        Err(e) => Err(format!("{} cannot be opened: {e}", path.display())),
    }
}

/// The opening itself, shared by the window and the privileged run: read-write and exclusive first;
/// a read-only medium, or one somebody else has claimed, opens read-only.
#[cfg(unix)]
fn open_as_this_account(path: &Path) -> std::io::Result<(std::fs::File, bool)> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut rw = std::fs::OpenOptions::new();
    rw.read(true).write(true);
    if exclusive(path) {
        rw.custom_flags(libc::O_EXCL);
    }
    match rw.open(path) {
        Ok(f) => Ok((f, true)),
        Err(e) if matches!(e.raw_os_error(), Some(libc::EROFS) | Some(libc::EBUSY)) => std::fs::File::open(path).map(|f| (f, false)),
        Err(e) => Err(e),
    }
}

// ── UDisks2 ─────────────────────────────────────────────────────────────

/// May polkit put up a password prompt? Not when `FB_NO_AUTH_PROMPTS` is set (tests on a desktop in use).
#[cfg(unix)]
fn auth_flags() -> gtk::gio::DBusCallFlags {
    if std::env::var_os("FB_NO_AUTH_PROMPTS").is_some() { gtk::gio::DBusCallFlags::NONE } else { gtk::gio::DBusCallFlags::ALLOW_INTERACTIVE_AUTHORIZATION }
}

/// The UDisks2 object of the block device at `path` (matched by its node, its preferred name or one
/// of its links), from `GetManagedObjects`.
#[cfg(unix)]
pub fn udisks_object(reply: &gtk::glib::Variant, path: &Path) -> Option<String> {
    let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let wanted = [path.to_string_lossy().into_owned(), canonical.to_string_lossy().into_owned()];
    let text = |v: &gtk::glib::Variant| -> String {
        let bytes: Vec<u8> = v.get::<Vec<u8>>().unwrap_or_default();
        String::from_utf8_lossy(bytes.split(|b| *b == 0).next().unwrap_or_default()).into_owned()
    };
    let objects = reply.child_value(0);
    for i in 0..objects.n_children() {
        let entry = objects.child_value(i);
        let object = entry.child_value(0).str().unwrap_or_default().to_string();
        let ifaces = entry.child_value(1);
        for j in 0..ifaces.n_children() {
            let iface = ifaces.child_value(j);
            if iface.child_value(0).str() != Some("org.freedesktop.UDisks2.Block") {
                continue;
            }
            let props = iface.child_value(1);
            let mut names = Vec::new();
            for k in 0..props.n_children() {
                let prop = props.child_value(k);
                let (name, value) = (prop.child_value(0).str().unwrap_or_default().to_string(), prop.child_value(1).as_variant());
                let Some(value) = value else { continue };
                match name.as_str() {
                    "Device" | "PreferredDevice" => names.push(text(&value)),
                    "Symlinks" => names.extend((0..value.n_children()).map(|n| text(&value.child_value(n)))),
                    _ => {}
                }
            }
            if names.iter().any(|n| wanted.contains(n)) {
                return Some(object);
            }
        }
    }
    None
}

/// Asks UDisks2 to open the device (`Block.OpenDevice`): polkit decides, asking for the administrator
/// password where its rules say so. `None` where UDisks2 is not there or does not know the device;
/// an error where the person refused.
#[cfg(unix)]
pub fn udisks(path: &Path) -> Result<Option<DeviceFile>, String> {
    use gtk::gio;
    use gtk::gio::prelude::*;
    use gtk::glib;
    let Ok(conn) = gio::bus_get_sync(gio::BusType::System, gio::Cancellable::NONE) else { return Ok(None) };
    let Ok(reply) = conn.call_sync(
        Some("org.freedesktop.UDisks2"),
        "/org/freedesktop/UDisks2",
        "org.freedesktop.DBus.ObjectManager",
        "GetManagedObjects",
        None,
        Some(glib::VariantTy::new("(a{oa{sa{sv}}})").unwrap()),
        gio::DBusCallFlags::NONE,
        5000,
        gio::Cancellable::NONE,
    ) else {
        return Ok(None);
    };
    let Some(object) = udisks_object(&reply, path) else { return Ok(None) };
    let attempt = |mode: &str, flags: Option<i32>| {
        let options = glib::VariantDict::new(None);
        if let Some(f) = flags {
            options.insert_value("flags", &f.to_variant());
        }
        let args = glib::Variant::tuple_from_iter([mode.to_variant(), options.end()]);
        conn.call_with_unix_fd_list_sync(
            Some("org.freedesktop.UDisks2"),
            &object,
            "org.freedesktop.UDisks2.Block",
            "OpenDevice",
            Some(&args),
            Some(glib::VariantTy::new("(h)").unwrap()),
            auth_flags(),
            crate::drives::AUTH_TIMEOUT_MS,
            gio::UnixFDList::NONE,
            gio::Cancellable::NONE,
        )
    };
    let mut last = String::new();
    // Read-write and exclusive first, then without the claim (an older UDisks2 refuses flags), then
    // read-only (a write-protected medium).
    for (mode, flags) in [("rw", Some(libc::O_EXCL)), ("rw", None), ("r", None)] {
        match attempt(mode, flags) {
            Ok((answer, Some(fds))) => {
                let index = answer.child_value(0).get::<glib::variant::Handle>().map(|h| h.0).unwrap_or(0);
                let fd = fds.get(index).map_err(|e| format!("UDisks2 opened {} but handed nothing over: {e}", path.display()))?;
                return device_file(path, std::fs::File::from(fd), mode == "rw").map(Some);
            }
            Ok((_, None)) => last = format!("UDisks2 opened {} but handed nothing over.", path.display()),
            Err(e) => {
                let text = gio::DBusError::remote_error(&e).map(|_| strip_dbus_prefix(&e.to_string())).unwrap_or_else(|| e.to_string());
                let name = gio::DBusError::remote_error(&e).map(|n| n.to_string()).unwrap_or_default();
                if name.ends_with("NotAuthorized") || name.ends_with("NotAuthorizedDismissed") || name.ends_with("NotAuthorizedCanObtain") {
                    return Err(format!("{} was not opened: {text}", path.display()));
                }
                last = text;
            }
        }
    }
    Err(format!("UDisks2 cannot open {}: {last}", path.display()))
}

#[cfg(unix)]
fn strip_dbus_prefix(msg: &str) -> String {
    msg.split_once(": ").map(|(_, rest)| rest.to_string()).unwrap_or_else(|| msg.to_string())
}

// ── The privileged run ──────────────────────────────────────────────────

/// Opens the device through `exe --open-device <path>` run by pkexec (or by the program
/// `FAILBRAUWSER_ELEVATE` names, which the tests use: no password, no root), whose standard output
/// is one end of a socket pair: the open file arrives over it.
#[cfg(unix)]
pub fn privileged(exe: &Path, path: &Path) -> Result<DeviceFile, String> {
    let prefix = std::env::var(crate::fsformat::act::SEAM).ok().filter(|p| !p.trim().is_empty()).unwrap_or_else(|| "pkexec".into());
    privileged_through(&prefix, exe, path)
}

/// [`privileged`] started through `prefix` (a program and its first arguments).
#[cfg(unix)]
pub fn privileged_through(prefix: &str, exe: &Path, path: &Path) -> Result<DeviceFile, String> {
    use std::os::unix::net::UnixStream;
    use std::process::{Command, Stdio};
    let (ours, theirs) = UnixStream::pair().map_err(|e| format!("no socket to receive {} over: {e}", path.display()))?;
    let mut argv = prefix.split_whitespace();
    let program = argv.next().unwrap_or("pkexec").to_string();
    let mut command = Command::new(&program);
    command.args(argv).arg(exe).arg(ARG).arg(path).stdin(Stdio::null()).stdout(Stdio::from(std::os::fd::OwnedFd::from(theirs))).stderr(Stdio::piped());
    let child = command.spawn().map_err(|e| format!("{program} cannot be started: {e}"))?;
    // Our copy of the run's end goes, so a run that ends without a word ends the wait too.
    drop(command);
    let received = receive(&ours);
    drop(ours);
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    match received {
        Ok((Some(fd), words)) => {
            let writable = words.trim() == "rw";
            device_file(path, std::fs::File::from(fd), writable)
        }
        Ok((None, words)) if !words.trim().is_empty() => Err(words.trim_start_matches("no").trim().to_string()),
        _ => {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            // pkexec: 126 is a dismissed prompt, 127 a refused one.
            Err(match out.status.code() {
                Some(126) | Some(127) => format!("{} was not opened: the administrator password was not given.", path.display()),
                _ if !err.is_empty() => err,
                _ => format!("{} was not opened.", path.display()),
            })
        }
    }
}

/// One message from the privileged run: its words, and the open file when one came along.
#[cfg(unix)]
fn receive(sock: &std::os::unix::net::UnixStream) -> std::io::Result<(Option<std::os::fd::OwnedFd>, String)> {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    let mut data = [0u8; 4096];
    let mut iov = libc::iovec { iov_base: data.as_mut_ptr().cast(), iov_len: data.len() };
    // SAFETY: CMSG_SPACE is a pure size computation.
    let space = unsafe { libc::CMSG_SPACE(std::mem::size_of::<libc::c_int>() as u32) } as usize;
    let mut control = vec![0u8; space];
    // SAFETY: zeroed is a valid msghdr; every pointer set below outlives the call.
    let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;
    msg.msg_control = control.as_mut_ptr().cast();
    msg.msg_controllen = space as _;
    // SAFETY: msg points at live buffers of the sizes it names.
    let n = unsafe { libc::recvmsg(sock.as_raw_fd(), &mut msg, libc::MSG_CMSG_CLOEXEC) };
    if n < 0 {
        return Err(std::io::Error::last_os_error());
    }
    let mut fd = None;
    // SAFETY: the control buffer was filled by recvmsg and is walked with the kernel's own macros.
    unsafe {
        let mut c = libc::CMSG_FIRSTHDR(&msg);
        while !c.is_null() {
            if (*c).cmsg_level == libc::SOL_SOCKET && (*c).cmsg_type == libc::SCM_RIGHTS {
                let raw = std::ptr::read_unaligned(libc::CMSG_DATA(c) as *const libc::c_int);
                fd = Some(OwnedFd::from_raw_fd(raw));
            }
            c = libc::CMSG_NXTHDR(&msg, c);
        }
    }
    Ok((fd, String::from_utf8_lossy(&data[..n as usize]).into_owned()))
}

/// Sends the open file and its words over the socket that is this process's standard output.
#[cfg(unix)]
fn send(sock: libc::c_int, file: Option<&std::fs::File>, words: &str) -> std::io::Result<()> {
    use std::os::fd::AsRawFd;
    let mut iov = libc::iovec { iov_base: words.as_ptr() as *mut _, iov_len: words.len().max(1) };
    let zero = [0u8; 1];
    if words.is_empty() {
        iov.iov_base = zero.as_ptr() as *mut _;
    }
    // SAFETY: pure size computations.
    let space = unsafe { libc::CMSG_SPACE(std::mem::size_of::<libc::c_int>() as u32) } as usize;
    let mut control = vec![0u8; space];
    // SAFETY: zeroed is a valid msghdr; every pointer set below outlives the call.
    let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;
    if let Some(f) = file {
        msg.msg_control = control.as_mut_ptr().cast();
        msg.msg_controllen = space as _;
        // SAFETY: the control buffer holds exactly one descriptor's message, built with the kernel's macros.
        unsafe {
            let c = libc::CMSG_FIRSTHDR(&msg);
            (*c).cmsg_level = libc::SOL_SOCKET;
            (*c).cmsg_type = libc::SCM_RIGHTS;
            (*c).cmsg_len = libc::CMSG_LEN(std::mem::size_of::<libc::c_int>() as u32) as _;
            std::ptr::write_unaligned(libc::CMSG_DATA(c) as *mut libc::c_int, f.as_raw_fd());
        }
    }
    // SAFETY: msg points at live buffers of the sizes it names.
    if unsafe { libc::sendmsg(sock, &msg, 0) } < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// What the administrator may be asked to open: a block device, nothing else. Run unprivileged (the
/// tests' stand-in) it opens what this account could open anyway.
#[cfg(unix)]
fn may_open_as(path: &Path, root: bool) -> Result<(), String> {
    use std::os::unix::fs::FileTypeExt;
    let m = std::fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if root && !m.file_type().is_block_device() {
        return Err(format!("{} is no drive: only drives are opened as the administrator.", path.display()));
    }
    Ok(())
}

/// `failbrauwser --open-device <path>`, the privileged half: opens the drive and hands the open file
/// to the window over standard output. Answers the exit code.
#[cfg(unix)]
pub fn main(args: &[String]) -> i32 {
    let Some(path) = args.first().map(Path::new) else {
        eprintln!("usage: failbrauwser {ARG} <drive>");
        return 2;
    };
    // SAFETY: no arguments, no memory.
    let root = unsafe { libc::geteuid() } == 0;
    let opened = may_open_as(path, root).and_then(|()| open_as_this_account(path).map_err(|e| format!("{} cannot be opened: {e}", path.display())));
    let sent = match &opened {
        Ok((file, writable)) => send(1, Some(file), if *writable { "rw" } else { "r" }),
        Err(why) => send(1, None, &format!("no\n{why}")),
    };
    match (opened, sent) {
        (Ok(_), Ok(())) => 0,
        (_, Err(e)) => {
            eprintln!("the drive cannot be handed over: {e}");
            1
        }
        (Err(_), Ok(())) => 1,
    }
}

// ── Windows ─────────────────────────────────────────────────────────────

#[cfg(windows)]
pub use win::{main, windows_refusal};

#[cfg(windows)]
mod win {
    use super::*;
    use std::os::windows::io::{FromRawHandle, RawHandle};
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{CloseHandle, DuplicateHandle, DUPLICATE_SAME_ACCESS, GENERIC_READ, GENERIC_WRITE, HANDLE};
    use windows::Win32::Storage::FileSystem::{CreateFileW, GetVolumeInformationW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING};
    use windows::Win32::System::Ioctl::{GET_LENGTH_INFORMATION, IOCTL_DISK_GET_LENGTH_INFO};
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcess, PROCESS_DUP_HANDLE};
    use windows::Win32::System::IO::DeviceIoControl;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// `E` for `\\.\E:`; `None` for a whole drive (`\\.\PhysicalDrive1`).
    fn letter(path: &Path) -> Option<char> {
        let t = path.to_string_lossy();
        let rest = t.strip_prefix(r"\\.\")?;
        let b = rest.as_bytes();
        (b.len() == 2 && b[0].is_ascii_alphabetic() && b[1] == b':').then(|| b[0] as char)
    }

    /// A whole drive opens read-only on Windows; a volume is written only while Windows names no file
    /// system on it.
    pub fn windows_refusal(path: &Path) -> Option<String> {
        let Some(l) = letter(path) else { return Some("On Windows a whole drive opens read-only.".into()) };
        let root = wide(&format!("{l}:\\"));
        let mut fs = [0u16; 64];
        let named = unsafe { GetVolumeInformationW(PCWSTR(root.as_ptr()), None, None, None, None, Some(&mut fs)) }.is_ok();
        named.then(|| format!("Windows has a file system mounted on {l}: and reads it there, so failBrauwser does not write to it besides."))
    }

    fn create(path: &Path, write: bool) -> windows::core::Result<HANDLE> {
        let access = if write { GENERIC_READ.0 | GENERIC_WRITE.0 } else { GENERIC_READ.0 };
        unsafe { CreateFileW(PCWSTR(wide(&path.to_string_lossy()).as_ptr()), access, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(0), None) }
    }

    fn length(h: HANDLE) -> Option<u64> {
        let mut info = GET_LENGTH_INFORMATION::default();
        let mut got = 0u32;
        unsafe { DeviceIoControl(h, IOCTL_DISK_GET_LENGTH_INFO, None, 0, Some((&raw mut info).cast()), std::mem::size_of::<GET_LENGTH_INFORMATION>() as u32, Some(&raw mut got), None) }.ok()?;
        Some(info.Length as u64)
    }

    /// Opens as this instance: read-write for a volume where it may, read-only otherwise and for a whole drive.
    fn open_here(path: &Path) -> windows::core::Result<(HANDLE, bool)> {
        if letter(path).is_some() {
            if let Ok(h) = create(path, true) {
                return Ok((h, true));
            }
        }
        create(path, false).map(|h| (h, false))
    }

    fn device_file(path: &Path, h: HANDLE, writable: bool) -> Result<DeviceFile, String> {
        let size = length(h).ok_or_else(|| format!("{}: its size cannot be read", path.display()));
        // SAFETY: the handle is ours alone from here on; the file closes it.
        let file = unsafe { std::fs::File::from_raw_handle(h.0 as RawHandle) };
        Ok(DeviceFile { path: path.to_path_buf(), file, size: size?, writable })
    }

    pub fn open(path: &Path) -> Result<DeviceFile, String> {
        match open_here(path) {
            Ok((h, writable)) => return device_file(path, h, writable),
            Err(e) if e.code() != windows::Win32::Foundation::E_ACCESSDENIED => return Err(format!("{} cannot be opened: {e}", path.display())),
            Err(_) => {}
        }
        // The elevated run opens it and puts a copy of its handle into this process.
        let answer = crate::fsformat::act::elevated(ARG, &[path.to_string_lossy().into_owned(), std::process::id().to_string()])?;
        let (value, mode) = answer.split_once(' ').unwrap_or((answer.as_str(), "r"));
        let raw: usize = value.trim().parse().map_err(|_| format!("The elevated run answered no handle for {}.", path.display()))?;
        device_file(path, HANDLE(raw as *mut _), mode.trim() == "rw")
    }

    /// `failbrauwser --open-device --outcome <file> <path> <window's process id>`, run elevated: opens the
    /// drive and duplicates the handle into the window's process, answering its value.
    pub fn main(args: &[String]) -> i32 {
        let (outcome, rest) = crate::fsformat::act::split_arguments(args);
        let answer = (|| -> Result<String, String> {
            let (Some(path), Some(pid)) = (rest.first(), rest.get(1).and_then(|p| p.parse::<u32>().ok())) else { return Err("A drive and the window's process are needed.".into()) };
            let (h, writable) = open_here(Path::new(path)).map_err(|e| format!("{path} cannot be opened: {e}"))?;
            let target = unsafe { OpenProcess(PROCESS_DUP_HANDLE, false, pid) }.map_err(|e| format!("the window cannot be reached: {e}"))?;
            let mut copy = HANDLE::default();
            let dup = unsafe { DuplicateHandle(GetCurrentProcess(), h, target, &mut copy, 0, false, DUPLICATE_SAME_ACCESS) };
            unsafe {
                let _ = CloseHandle(h);
                let _ = CloseHandle(target);
            }
            dup.map_err(|e| format!("the drive cannot be handed to the window: {e}"))?;
            Ok(format!("{} {}", copy.0 as usize, if writable { "rw" } else { "r" }))
        })();
        let (ok, text) = match answer {
            Ok(t) => (true, t),
            Err(t) => (false, t),
        };
        if let Some(path) = outcome.filter(|p| !p.is_empty()) {
            let _ = crate::fsformat::act::write_outcome(&path, &crate::fsformat::act::outcome_text(ok, &text));
        }
        if ok { 0 } else { 1 }
    }
}

#[cfg(not(any(unix, windows)))]
pub fn main(_: &[String]) -> i32 {
    eprintln!("failbrauwser {ARG} needs Linux or Windows");
    2
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn the_administrator_opens_drives_only() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("secret");
        std::fs::write(&f, b"x").unwrap();
        assert!(may_open_as(&f, true).unwrap_err().contains("no drive"), "root never hands out a file");
        assert!(may_open_as(&f, false).is_ok(), "unprivileged it opens what the account could open anyway");
        assert!(may_open_as(&dir.path().join("gone"), false).is_err());
    }

    #[test]
    fn a_file_opens_directly_with_its_size() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("disk.img");
        std::fs::write(&f, vec![0u8; 12345]).unwrap();
        let d = direct(&f).unwrap().expect("this account may open its own file");
        assert_eq!((d.size, d.writable), (12345, true));
    }

    #[test]
    fn the_open_file_crosses_the_socket() {
        use std::io::{Read, Seek};
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("disk.img");
        std::fs::write(&f, b"handed over").unwrap();
        let (a, b) = std::os::unix::net::UnixStream::pair().unwrap();
        let file = std::fs::File::open(&f).unwrap();
        use std::os::fd::AsRawFd;
        send(b.as_raw_fd(), Some(&file), "r").unwrap();
        send(b.as_raw_fd(), None, "no\nrefused").unwrap();
        let (fd, words) = receive(&a).unwrap();
        assert_eq!(words, "r");
        let mut got = std::fs::File::from(fd.expect("a descriptor came along"));
        got.rewind().unwrap();
        let mut text = String::new();
        got.read_to_string(&mut text).unwrap();
        assert_eq!(text, "handed over");
        let (none, why) = receive(&a).unwrap();
        assert!(none.is_none());
        assert_eq!(why, "no\nrefused");
    }

    #[test]
    fn udisks_names_a_device_by_node_preferred_name_or_link() {
        let text = "({objectpath '/org/freedesktop/UDisks2/block_devices/sdb1': {'org.freedesktop.UDisks2.Block': {'Device': <b'/dev/sdb1'>, 'PreferredDevice': <b'/dev/sdb1'>, 'Symlinks': <[b'/dev/disk/by-uuid/ABCD-1234', b'/dev/disk/by-label/STICK']>}}, objectpath '/org/freedesktop/UDisks2/block_devices/sda': {'org.freedesktop.UDisks2.Block': {'Device': <b'/dev/sda'>}}},)";
        let reply = gtk::glib::Variant::parse(Some(gtk::glib::VariantTy::new("(a{oa{sa{sv}}})").unwrap()), text).unwrap();
        assert_eq!(udisks_object(&reply, Path::new("/dev/sdb1")).as_deref(), Some("/org/freedesktop/UDisks2/block_devices/sdb1"));
        assert_eq!(udisks_object(&reply, Path::new("/dev/disk/by-label/STICK")).as_deref(), Some("/org/freedesktop/UDisks2/block_devices/sdb1"));
        assert_eq!(udisks_object(&reply, Path::new("/dev/sda")).as_deref(), Some("/org/freedesktop/UDisks2/block_devices/sda"));
        assert_eq!(udisks_object(&reply, Path::new("/dev/sdz")), None);
    }
}
