//! The syscall-level primitives the copy, delete, undo and trash engines share.
//!
//! Error-shape travels through `io::Error::raw_os_error` on both platforms, so the
//! `is_*` predicates below are the only place errno codes are matched. Identity uses
//! (volume, file id) pairs: dev/ino on Unix, volume serial + FileIdInfo on Windows.
//! The `\\?\` long-path prefix is applied only inside these calls (see `win::longpath`).

use std::io;
use std::path::Path;

/// Identity of a file within its filesystem: enough to spot hardlinks, to stop
/// directory walks at mount boundaries, and to detect same-file renames.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Identity {
    pub dev: u64,
    pub id: u128,
    pub nlink: u64,
}

// the trailing fallback is only reachable on targets that are neither Unix nor Windows
#[cfg_attr(any(unix, windows), allow(unreachable_code))]
pub fn identity(path: &Path, meta: &std::fs::Metadata) -> Identity {
    // Unix reads the metadata, Windows asks the path.
    let _ = (path, meta);
    #[cfg(unix)]
    return unix_identity(meta);
    #[cfg(windows)]
    return win_identity(path).unwrap_or(Identity { dev: 0, id: 0, nlink: 0 });
    #[cfg(not(any(unix, windows)))]
    let _ = (path, meta);
    Identity { dev: 0, id: 0, nlink: 0 }
}

/// The filesystem id holding `path`, when it can be told (queue keys, trash dedup).
pub fn device_of(path: &Path) -> Option<u64> {
    #[cfg(unix)]
    return unix_device_of(path);
    #[cfg(windows)]
    return win_device_of(path);
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        None
    }
}

/// dev of the entry itself (no symlink following): moving a symlink is decided by
/// the filesystem the link lives on, not the one its target points to.
pub fn entry_device(path: &Path) -> Option<u64> {
    #[cfg(unix)]
    return std::fs::symlink_metadata(path).ok().map(|m| {
        use std::os::unix::fs::MetadataExt;
        m.dev()
    });
    #[cfg(windows)]
    return std::fs::symlink_metadata(path).ok().map(|m| identity(path, &m).dev);
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        None
    }
}

/// Bytes available on the filesystem holding `path`; `None` when the filesystem
/// reports no size at all (a server that does not tell, not a full drive).
pub fn free_space(path: &Path) -> Option<u64> {
    #[cfg(unix)]
    return unix_free_space(path);
    #[cfg(windows)]
    return win_free_space(path);
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        None
    }
}

/// rename(2) that refuses to replace an existing target.
pub fn rename_noreplace(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(unix)]
    return unix_renameat(from, to, libc::RENAME_NOREPLACE);
    #[cfg(windows)]
    return win_movefile(from, to, false);
    #[cfg(not(any(unix, windows)))]
    Err(io::Error::from(io::ErrorKind::Unsupported))
}

/// Swap two directory entries atomically. Filesystems without swap support answer
/// unsupported (see `is_rename_flag_unsupported`), so callers can fall back to delete-first.
pub fn rename_swap(from: &Path, to: &Path) -> io::Result<()> {
    let _ = (&from, &to);
    #[cfg(unix)]
    return unix_renameat(from, to, libc::RENAME_EXCHANGE);
    #[cfg(windows)]
    return Err(io::Error::from(io::ErrorKind::Unsupported));
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (from, to);
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }
}

/// (atime, mtime) as (seconds, nanoseconds) since the Unix epoch, from metadata.
pub fn times(meta: &std::fs::Metadata) -> ((i64, i64), (i64, i64)) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ((meta.atime(), meta.atime_nsec()), (meta.mtime(), meta.mtime_nsec()))
    }
    #[cfg(windows)]
    {
        let at = |t: std::io::Result<std::time::SystemTime>| -> (i64, i64) {
            let Ok(t) = t else { return (0, 0) };
            match t.duration_since(std::time::UNIX_EPOCH) {
                Ok(d) => (d.as_secs() as i64, d.subsec_nanos() as i64),
                Err(e) => {
                    let d = e.duration();
                    (-(d.as_secs() as i64), -(d.subsec_nanos() as i64))
                }
            }
        };
        (at(meta.accessed()), at(meta.modified()))
    }
}

/// Best-effort timestamp restore (a failed mtime never fails a copy).
/// `atime`/`mtime` are (seconds, nanoseconds) since the Unix epoch, as MetadataExt gives.
pub fn set_times(path: &Path, atime: (i64, i64), mtime: (i64, i64), follow: bool) {
    #[cfg(unix)]
    return unix_set_times(path, atime, mtime, follow);
    #[cfg(windows)]
    return win_set_times(path, atime, mtime, follow);
    #[cfg(not(any(unix, windows)))]
    let _ = (path, atime, mtime, follow);
}

/// Recreate a symbolic link (the copy engine replans link targets verbatim).
pub fn make_symlink(target: &Path, link: &Path, target_is_dir: bool) -> io::Result<()> {
    // Only Windows makes folder links differently from file links.
    #[cfg(unix)]
    let _ = target_is_dir;
    #[cfg(unix)]
    return std::os::unix::fs::symlink(target, link);
    #[cfg(windows)]
    return win_symlink(target, link, target_is_dir);
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (target, link, target_is_dir);
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }
}

/// Permission bits as the views display them: the real mode on Unix; on Windows
/// distilled from the read-only attribute (the ACL truth comes with `win::sidname`).
#[cfg_attr(any(unix, windows), allow(unreachable_code))]
pub fn mode_of(meta: &std::fs::Metadata) -> u32 {
    #[cfg(unix)]
    return unix_mode_of(meta);
    #[cfg(not(unix))]
    return distilled_mode_of(meta);
    0
}

#[cfg(unix)]
fn unix_mode_of(meta: &std::fs::Metadata) -> u32 {
    use std::os::unix::fs::MetadataExt;
    meta.mode()
}

#[cfg(not(unix))]
fn distilled_mode_of(meta: &std::fs::Metadata) -> u32 {
    let ro = meta.permissions().readonly();
    if meta.is_dir() {
        if ro { 0o040555 } else { 0o040755 }
    } else if meta.file_type().is_symlink() {
        0o120777
    } else if ro {
        0o100444
    } else {
        0o100644
    }
}

/// The attribute names the properties dialog lists: the flags Windows carries on the
/// file itself (what Explorer's General tab shows); Unix knows no such notion.
#[cfg(windows)]
pub fn attribute_names(meta: &std::fs::Metadata) -> Vec<&'static str> {
    use std::os::windows::fs::MetadataExt;
    attribute_names_of(meta.file_attributes())
}

/// Kept as a pure mapping so the names are tested for every flag without needing a
/// disk that holds one of each.
#[cfg(windows)]
pub fn attribute_names_of(attributes: u32) -> Vec<&'static str> {
    // FILE_ATTRIBUTE_* values, in the order the dialog reads best; the noise flags
    // (NORMAL, DEVICE, NOT_CONTENT_INDEXED) stay out of the list on purpose.
    const FLAGS: &[(u32, &str)] = &[
        (0x1, "Read-only"),
        (0x2, "Hidden"),
        (0x4, "System"),
        (0x10, "Directory"),
        (0x20, "Archive"),
        (0x100, "Temporary"),
        (0x200, "Sparse"),
        (0x400, "Link"),
        (0x800, "Compressed"),
        (0x1000, "Offline"),
        (0x4000, "Encrypted"),
        (0x8000, "Integrity"),
    ];
    FLAGS.iter().filter(|(bit, _)| attributes & bit != 0).map(|(_, name)| *name).collect()
}

/// The three attributes a directory entry is read, hidden and system by — the ones `attrs_of` answers and
/// `set_attr_bits` touches. Windows has them; nowhere else has them to give.
pub const READONLY: u32 = 1;
pub const HIDDEN: u32 = 2;
pub const SYSTEM: u32 = 4;
#[cfg(windows)]
const THESE_BITS: u32 = READONLY | HIDDEN | SYSTEM;

/// The propagatable file attributes of a source: Windows answers the HIDDEN/SYSTEM/
/// READONLY mask (the ones a copy can safely re-set); Unix answers 0 because its
/// engine carries the mode bits instead.
pub fn attrs_of(path: &Path) -> u32 {
    #[cfg(windows)]
    {
        let w = crate::win::longpath::wide(path);
        let attrs = unsafe { windows::Win32::Storage::FileSystem::GetFileAttributesW(windows::core::PCWSTR(w.as_ptr())) };
        if attrs == windows::Win32::Storage::FileSystem::INVALID_FILE_ATTRIBUTES {
            0
        } else {
            attrs & 0x7 // READONLY | HIDDEN | SYSTEM
        }
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        0
    }
}

/// Applies `attrs_of` output to a fresh copy, keeping whatever else the new file
/// already carries (the archive bit and friends). Best effort, like set_times.
pub fn set_attrs(path: &Path, attrs: u32) {
    #[cfg(windows)]
    {
        if attrs & THESE_BITS == 0 {
            return;
        }
        let w = crate::win::longpath::wide(path);
        let pcw = windows::core::PCWSTR(w.as_ptr());
        let existing = unsafe { windows::Win32::Storage::FileSystem::GetFileAttributesW(pcw) };
        if existing == windows::Win32::Storage::FileSystem::INVALID_FILE_ATTRIBUTES {
            return;
        }
        let kept = existing & !THESE_BITS;
        let _ = unsafe { windows::Win32::Storage::FileSystem::SetFileAttributesW(pcw, windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES(kept | attrs & THESE_BITS)) };
    }
    #[cfg(not(windows))]
    let _ = (path, attrs);
}

/// Puts `add` on a path and takes `remove` off it, leaving every other attribute it carries alone — which
/// is what `set_attrs` cannot do, since it only ever puts the three bits on. Windows has these attributes;
/// nowhere else has them to give or to take away.
pub fn set_attr_bits(path: &Path, add: u32, remove: u32) {
    #[cfg(windows)]
    {
        let w = crate::win::longpath::wide(path);
        let pcw = windows::core::PCWSTR(w.as_ptr());
        let existing = unsafe { windows::Win32::Storage::FileSystem::GetFileAttributesW(pcw) };
        if existing == windows::Win32::Storage::FileSystem::INVALID_FILE_ATTRIBUTES {
            return;
        }
        let next = (existing & !(remove & THESE_BITS)) | (add & THESE_BITS);
        let _ = unsafe { windows::Win32::Storage::FileSystem::SetFileAttributesW(pcw, windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES(next)) };
    }
    #[cfg(not(windows))]
    let _ = (path, add, remove);
}

/// A quick "may I write here" hint (permission bits only, like access(2)).
pub fn can_write(path: &Path) -> bool {
    #[cfg(unix)]
    return unix_can_write(path);
    #[cfg(windows)]
    return win_can_write(path);
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        false
    }
}

// ---- error-shape predicates (errno / Win32 codes as control flow) ----

pub fn is_cross_device(e: &io::Error) -> bool {
    codes(e, &[EXDEV_CROSS])
}

pub fn is_exists(e: &io::Error) -> bool {
    codes(e, &EXISTS_CODES)
}

pub fn is_dir_not_empty(e: &io::Error) -> bool {
    codes(e, &NOT_EMPTY_CODES)
}

pub fn is_rename_flag_unsupported(e: &io::Error) -> bool {
    // Platform twins that never support a flag answer with a synthetic error (no raw code).
    matches!(e.kind(), io::ErrorKind::Unsupported) || codes(e, &SWAP_UNSUPPORTED_CODES)
}

/// Another holder is using the file (Explorer previews, running editors, AV scans).
pub fn is_sharing_violation(e: &io::Error) -> bool {
    codes(e, &SHARING_CODES)
}

fn codes(e: &io::Error, allowed: &[i32]) -> bool {
    e.raw_os_error().is_some_and(|c| allowed.contains(&c))
}

#[cfg(unix)]
const EXDEV_CROSS: i32 = libc::EXDEV;
#[cfg(windows)]
const EXDEV_CROSS: i32 = 17; // ERROR_NOT_SAME_DEVICE

#[cfg(unix)]
const EXISTS_CODES: [i32; 1] = [libc::EEXIST];
#[cfg(windows)]
const EXISTS_CODES: [i32; 2] = [80, 183]; // ERROR_FILE_EXISTS, ERROR_ALREADY_EXISTS

#[cfg(unix)]
const NOT_EMPTY_CODES: [i32; 1] = [libc::ENOTEMPTY];
#[cfg(windows)]
const NOT_EMPTY_CODES: [i32; 1] = [145]; // ERROR_DIR_NOT_EMPTY

#[cfg(unix)]
const SWAP_UNSUPPORTED_CODES: [i32; 3] = [libc::EINVAL, libc::ENOSYS, libc::EOPNOTSUPP];
#[cfg(windows)]
const SWAP_UNSUPPORTED_CODES: [i32; 0] = [];

#[cfg(unix)]
const SHARING_CODES: [i32; 1] = [libc::ETXTBSY];
#[cfg(windows)]
const SHARING_CODES: [i32; 2] = [32, 33]; // ERROR_SHARING_VIOLATION, ERROR_LOCK_VIOLATION

// ---- Unix bodies (verbatim moves from the engines) ----

#[cfg(unix)]
fn unix_renameat(from: &Path, to: &Path, flags: libc::c_uint) -> io::Result<()> {
    let (f, t) = (cpath(from)?, cpath(to)?);
    let r = unsafe { libc::renameat2(libc::AT_FDCWD, f.as_ptr(), libc::AT_FDCWD, t.as_ptr(), flags) };
    if r == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(unix)]
fn unix_set_times(path: &Path, atime: (i64, i64), mtime: (i64, i64), follow: bool) {
    let Ok(c) = cpath(path) else { return };
    let ts = [
        libc::timespec { tv_sec: atime.0, tv_nsec: atime.1 },
        libc::timespec { tv_sec: mtime.0, tv_nsec: mtime.1 },
    ];
    let flags = if follow { 0 } else { libc::AT_SYMLINK_NOFOLLOW };
    unsafe {
        libc::utimensat(libc::AT_FDCWD, c.as_ptr(), ts.as_ptr(), flags);
    }
}

#[cfg(unix)]
fn unix_can_write(path: &Path) -> bool {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let Ok(c) = CString::new(path.as_os_str().as_bytes()) else { return false };
    unsafe { libc::access(c.as_ptr(), libc::W_OK) == 0 }
}

#[cfg(unix)]
fn unix_free_space(path: &Path) -> Option<u64> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let c = CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut st) } != 0 {
        return None;
    }
    if st.f_blocks == 0 {
        return None;
    }
    Some(st.f_bavail as u64 * st.f_frsize as u64)
}

#[cfg(unix)]
fn cpath(p: &Path) -> io::Result<std::ffi::CString> {
    use std::os::unix::ffi::OsStrExt;
    std::ffi::CString::new(p.as_os_str().as_bytes()).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))
}

// ---- Windows bodies ----

/// Whether both paths live on the same filesystem (move-by-rename vs copy+delete).
pub fn same_filesystem(a: &Path, b: &Path) -> bool {
    #[cfg(unix)]
    return unix_same_filesystem(a, b);
    #[cfg(windows)]
    return win_same_filesystem(a, b);
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (a, b);
        false
    }
}

/// Whether process `pid` runs and is this same program: a record left by a process that is
/// gone — or whose number now belongs to another program — is a leftover (README: *Resuming
/// an interrupted operation*). Linux reads the command name, Windows asks the process for
/// its image and compares the file names.
pub fn process_runs(pid: u32) -> bool {
    #[cfg(unix)]
    return unix_process_runs(pid);
    #[cfg(windows)]
    return win_process_runs(pid);
    #[cfg(not(any(unix, windows)))]
    {
        let _ = pid;
        false
    }
}

#[cfg(unix)]
fn unix_process_runs(pid: u32) -> bool {
    let comm = |p: String| std::fs::read_to_string(format!("/proc/{p}/comm")).ok().map(|s| s.trim().to_string());
    match (comm(pid.to_string()), comm("self".into())) {
        (Some(theirs), Some(ours)) => theirs == ours,
        _ => false,
    }
}

#[cfg(windows)]
fn win_process_runs(pid: u32) -> bool {
    use windows::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
    use windows::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW};
    let Ok(h) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }) else { return false };
    let mut code = 0u32;
    let alive = unsafe { GetExitCodeProcess(h, &mut code) }.is_ok() && code == STILL_ACTIVE.0 as u32;
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    let image = unsafe { QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, windows::core::PWSTR(buf.as_mut_ptr()), &mut len) }.ok().map(|()| String::from_utf16_lossy(&buf[..len as usize]));
    unsafe {
        let _ = CloseHandle(h);
    }
    let name = |p: &Path| p.file_name().map(|n| n.to_string_lossy().to_lowercase());
    let ours = std::env::current_exe().ok().and_then(|p| name(&p));
    alive && image.is_some_and(|i| name(Path::new(&i)) == ours && ours.is_some())
}

#[cfg(unix)]
fn unix_same_filesystem(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (std::fs::metadata(a), std::fs::metadata(b)) {
        (Ok(x), Ok(y)) => x.dev() == y.dev(),
        _ => false,
    }
}

#[cfg(unix)]
fn unix_identity(meta: &std::fs::Metadata) -> Identity {
    use std::os::unix::fs::MetadataExt;
    Identity { dev: meta.dev(), id: meta.ino() as u128, nlink: meta.nlink() }
}

#[cfg(unix)]
fn unix_device_of(path: &Path) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(path).ok().map(|m| m.dev())
}

#[cfg(windows)]
fn win_same_filesystem(a: &Path, b: &Path) -> bool {
    match (volume_root(a), volume_root(b)) {
        (Some(x), Some(y)) => x == y,
        _ => false,
    }
}

#[cfg(windows)]
fn volume_root(path: &Path) -> Option<String> {
    crate::win::volume::volume_root_string(path)
}

#[cfg(windows)]
fn win_movefile(from: &Path, to: &Path, replace: bool) -> io::Result<()> {
    use windows::Win32::Storage::FileSystem::{
        MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
    };
    let (f, t) = (crate::win::longpath::wide(from), crate::win::longpath::wide(to));
    let flags = MOVEFILE_WRITE_THROUGH | if replace { MOVEFILE_REPLACE_EXISTING } else { Default::default() };
    unsafe { MoveFileExW(windows::core::PCWSTR(f.as_ptr()), windows::core::PCWSTR(t.as_ptr()), flags) }
        .map_err(crate::win::err::to_io)
}

#[cfg(windows)]
fn win_device_of(path: &Path) -> Option<u64> {
    use windows::Win32::Storage::FileSystem::GetVolumeInformationW;
    // The probe names a volume by its root — a drive letter or the server\share of a
    // UNC path — and plain, not `\\?\`: anything else answers ERROR_INVALID_NAME, which
    // here would turn every queue key into "unknown" and run same-drive copies at once.
    let root = win_volume_root(path)?;
    let w = crate::win::longpath::plain_wide(Path::new(&root));
    let mut serial = 0u32;
    if unsafe { GetVolumeInformationW(windows::core::PCWSTR(w.as_ptr()), None, Some(&raw mut serial), None, None, None) }.is_ok() {
        Some(serial as u64)
    } else {
        None
    }
}

/// The volume root of `path` as a plain string: `C:\` or `\\server\share\`.
#[cfg(windows)]
fn win_volume_root(path: &Path) -> Option<String> {
    let text = path.to_string_lossy().replace('/', "\\");
    if text.starts_with("\\\\?\\") {
        return None; // an already-extended path is no volume name to probe
    }
    if text.as_bytes().get(1) == Some(&b':') {
        return Some(format!("{}:\\", text[..1].to_uppercase()));
    }
    if text.starts_with("\\\\") {
        let share: Vec<&str> = text[2..].split('\\').filter(|s| !s.is_empty()).take(2).collect();
        if !share.is_empty() {
            return Some(format!("\\\\{}\\", share.join("\\")));
        }
    }
    None
}

#[cfg(windows)]
fn win_free_space(path: &Path) -> Option<u64> {
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let w = crate::win::longpath::wide(path);
    let mut free = 0u64;
    let mut total = 0u64;
    if unsafe { GetDiskFreeSpaceExW(windows::core::PCWSTR(w.as_ptr()), Some(&raw mut free), Some(&raw mut total), None) }.is_err() {
        return None;
    }
    if total == 0 {
        return None;
    }
    Some(free)
}

/// Open with no access rights at all: metadata queries only, never blocks on
/// sharing, works on directories and reparse points.
#[cfg(windows)]
fn open_query(path: &Path, extra_flags: u32) -> io::Result<windows::Win32::Foundation::HANDLE> {
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    let w = crate::win::longpath::wide(path);
    unsafe {
        CreateFileW(
            windows::core::PCWSTR(w.as_ptr()),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(extra_flags),
            None,
        )
    }
    .map_err(crate::win::err::to_io)
}

#[cfg(windows)]
fn win_identity(path: &Path) -> io::Result<Identity> {
    use windows::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_INFO,
        GetFileInformationByHandle, GetFileInformationByHandleEx,
    };
    let h = open_query(path, FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0)?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    let nlink = if unsafe { GetFileInformationByHandle(h, &mut info) }.is_ok() { info.nNumberOfLinks as u64 } else { 1 };
    let mut id = FILE_ID_INFO::default();
    let r = unsafe {
        GetFileInformationByHandleEx(
            h,
            windows::Win32::Storage::FileSystem::FileIdInfo,
            &mut id as *mut FILE_ID_INFO as *mut core::ffi::c_void,
            std::mem::size_of::<FILE_ID_INFO>() as u32,
        )
    };
    unsafe {
        let _ = windows::Win32::Foundation::CloseHandle(h);
    }
    r.map_err(crate::win::err::to_io)?;
    let file_id = u128::from_le_bytes(id.FileId.Identifier);
    Ok(Identity { dev: id.VolumeSerialNumber as u64, id: file_id, nlink })
}

/// FILE_WRITE_ATTRIBUTES is enough to set timestamps and bypasses sharing checks.
#[cfg(windows)]
fn win_set_times(path: &Path, atime: (i64, i64), mtime: (i64, i64), follow: bool) {
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_WRITE_ATTRIBUTES, OPEN_EXISTING,
    };
    // FILETIME: 100ns ticks since 1601-01-01; Unix seconds + this offset = Windows epoch.
    const EPOCH_SHIFT: i64 = 11_644_473_600;
    let to_filetime = |t: (i64, i64)| -> Option<windows::Win32::Foundation::FILETIME> {
        let ticks = (t.0.checked_add(EPOCH_SHIFT)?.checked_mul(10_000_000))?.checked_add(t.1 / 100)?;
        Some(windows::Win32::Foundation::FILETIME {
            dwLowDateTime: (ticks as u64 & u32::MAX as u64) as u32,
            dwHighDateTime: (ticks as u64 >> 32) as u32,
        })
    };
    let (a, m) = (to_filetime(atime), to_filetime(mtime));
    let w = crate::win::longpath::wide(path);
    let flags = FILE_FLAGS_AND_ATTRIBUTES(
        FILE_ATTRIBUTE_NORMAL.0 | FILE_FLAG_BACKUP_SEMANTICS.0 | if follow { 0 } else { FILE_FLAG_OPEN_REPARSE_POINT.0 },
    );
    let Ok(h) = (unsafe {
        CreateFileW(
            windows::core::PCWSTR(w.as_ptr()),
            FILE_WRITE_ATTRIBUTES.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            flags,
            None,
        )
    }) else {
        return;
    };
    unsafe {
        let _ = windows::Win32::Storage::FileSystem::SetFileTime(
            h,
            None,
            a.as_ref().map(|f| f as *const windows::Win32::Foundation::FILETIME),
            m.as_ref().map(|f| f as *const windows::Win32::Foundation::FILETIME),
        );
        let _ = windows::Win32::Foundation::CloseHandle(h);
    }
}

#[cfg(windows)]
fn win_symlink(target: &Path, link: &Path, target_is_dir: bool) -> io::Result<()> {
    use windows::Win32::Storage::FileSystem::{
        CreateSymbolicLinkW, SYMBOLIC_LINK_FLAG_ALLOW_UNPRIVILEGED_CREATE, SYMBOLIC_LINK_FLAG_DIRECTORY,
    };
    let (t, l) = (crate::win::longpath::wide(target), crate::win::longpath::wide(link));
    let dir = if target_is_dir { SYMBOLIC_LINK_FLAG_DIRECTORY } else { Default::default() };
    let tp = windows::core::PCWSTR(t.as_ptr());
    let lp = windows::core::PCWSTR(l.as_ptr());
    // Without Developer Mode the unprivileged flag fails; fall back to the
    // privileged path, which answers 1314 when neither is available.
    if unsafe { CreateSymbolicLinkW(tp, lp, dir | SYMBOLIC_LINK_FLAG_ALLOW_UNPRIVILEGED_CREATE) } {
        return Ok(());
    }
    if unsafe { CreateSymbolicLinkW(tp, lp, dir) } {
        return Ok(());
    }
    Err(crate::win::err::last())
}

#[cfg(windows)]
fn win_can_write(path: &Path) -> bool {
    use windows::Win32::Storage::FileSystem::{GetFileAttributesW, INVALID_FILE_ATTRIBUTES};
    let w = crate::win::longpath::wide(path);
    let attrs = unsafe { GetFileAttributesW(windows::core::PCWSTR(w.as_ptr())) };
    attrs != INVALID_FILE_ATTRIBUTES && (attrs & windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_READONLY.0) == 0
}

#[cfg(windows)]
#[cfg(test)]
mod tests {
    use super::{HIDDEN, READONLY, SYSTEM, attribute_names_of, attrs_of, set_attr_bits};

    #[test]
    fn attribute_names_follow_the_flags_and_skip_the_noise() {
        assert_eq!(attribute_names_of(0x80), Vec::<&str>::new(), "a plain NORMAL file lists nothing");
        assert_eq!(attribute_names_of(0x1 | 0x2), ["Read-only", "Hidden"], "the names follow the bit order the dialog lists");
        assert_eq!(attribute_names_of(0x400), ["Link"], "a reparse point reads as Link");
        let all = attribute_names_of(0x1 | 0x2 | 0x4 | 0x10 | 0x20 | 0x100 | 0x200 | 0x400 | 0x800 | 0x1000 | 0x4000 | 0x8000);
        assert_eq!(all.len(), 12, "every listed flag gets exactly one name");
        assert_eq!(attribute_names_of(0x2000), Vec::<&str>::new(), "NOT_CONTENT_INDEXED is noise and stays out");
    }

    /// The three bits go on and come back off one at a time, and nothing else the entry carries changes:
    /// that is what a feature marking a folder and taking the mark back later has to be able to promise.
    #[cfg(windows)]
    #[test]
    fn the_three_bits_are_put_on_and_taken_back_off_one_at_a_time() {
        let here = tempfile::tempdir().expect("a folder of its own");
        let file = here.path().join("entry");
        std::fs::write(&file, b"x").expect("a file to mark");
        set_attr_bits(&file, HIDDEN | SYSTEM, 0);
        assert_eq!(attrs_of(&file) & (HIDDEN | SYSTEM), HIDDEN | SYSTEM, "the two bits were not put on");
        set_attr_bits(&file, 0, HIDDEN);
        assert_eq!(attrs_of(&file) & (HIDDEN | SYSTEM), SYSTEM, "taking one bit off took the other with it");
        set_attr_bits(&file, 0, SYSTEM);
        assert_eq!(attrs_of(&file) & (READONLY | HIDDEN | SYSTEM), 0, "the bits stand after they were taken off");
        assert_eq!(std::fs::read(&file).expect("the marked file"), b"x", "marking an entry changed what it holds");
    }
}

#[cfg(windows)]
#[cfg(test)]
mod queue_key_tests {
    use super::*;
    #[test]
    fn one_folder_answers_the_same_device_key_every_time() {
        let base = std::env::current_exe().unwrap().parent().unwrap().parent().unwrap().parent().unwrap().join("tmp");
        let d = tempfile::tempdir_in(&base).unwrap();
        let k1 = device_of(d.path());
        assert!(k1.is_some(), "a folder on a real volume answers with a key at all — without one nothing ever queues");
        let k2 = device_of(d.path());
        assert_eq!(k1, k2, "same folder, same key");
        let sub = d.path().join("out");
        std::fs::create_dir(&sub).unwrap();
        assert_eq!(k1, device_of(&sub), "two folders on one volume agree");
    }

    #[test]
    fn volume_roots_name_the_volume_not_the_folder() {
        assert_eq!(win_volume_root(Path::new(r"c:\users\me")).unwrap(), r"C:\");
        assert_eq!(win_volume_root(Path::new("a:/mixed/seps")).unwrap(), r"A:\");
        assert_eq!(win_volume_root(Path::new(r"\\srv\share\dir\f.bin")).unwrap(), r"\\srv\share\");
        assert_eq!(win_volume_root(Path::new(r"\\?\C:\x")), None, "the extended form is not a volume name");
    }
}
