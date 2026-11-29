//! Archives as folders: listings (cached), nested archives, and edits that are written back
//! through every level of nesting.
//!
//! An archive inside an archive is extracted once into a cache folder and worked on there;
//! after a change it is put back into its container, and that container into its own, up
//! to the file on disk. All methods block; call them from worker threads.

use super::{ArchiveError, ArchiveTree, Helper, Result};
use crate::location::ArchiveLoc;
use crate::osprim;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

/// Identifies a version of a file: when any of these change, cached data is stale.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Stamp {
    mtime_ns: i128,
    size: u64,
    ino: u128,
}

fn stamp(p: &Path) -> Result<Stamp> {
    // A drive's node says nothing about its contents: its listing is dropped after each edit instead.
    if crate::blockdev::is_device_path(p) {
        return Ok(Stamp::default());
    }
    let m = std::fs::metadata(p).map_err(|e| ArchiveError::new("notfound", format!("{}: {e}", p.display())))?;
    let mt = osprim::times(&m).1;
    Ok(Stamp { mtime_ns: mt.0 as i128 * 1_000_000_000 + mt.1 as i128, size: m.len(), ino: osprim::identity(p, &m).id })
}

#[derive(Debug)]
pub struct Archive {
    pub format: String,
    pub writable: bool,
    pub readonly_reason: Option<String>,
    pub tree: ArchiveTree,
}

type NestedKey = (PathBuf, Vec<String>);
/// A listing is keyed by the file on disk, the archives inside it that lead to the one listed, and
/// the kind the file was read as: the same bytes answered by the detected reader and by a chosen
/// one are two different answers (M14 *Open as*).
type ListingKey = (PathBuf, Vec<String>, Option<String>);

#[derive(Default)]
struct State {
    listings: HashMap<ListingKey, (Stamp, Arc<Archive>)>,
    /// Nested archive → (its working copy, the container's stamp when it was made). Only an edit
    /// makes one, and it is removed again once the edit is written back.
    nested: HashMap<NestedKey, (PathBuf, Stamp)>,
    /// Per archive (nested ones have their own), for this session only.
    passwords: HashMap<NestedKey, String>,
}

pub struct Vfs {
    helper: Helper,
    cache: PathBuf,
    state: Mutex<State>,
}

fn hash_key(k: &impl Hash) -> String {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    k.hash(&mut h);
    format!("{:016x}", h.finish())
}

/// The extracted copy of `entry` below `dest`, once it is there as a file. The entry's name comes
/// from the archive and is no place on disk: a name reaching out of `dest` (`..`, an absolute path,
/// on Windows a drive or stream prefix) is refused, and so is one where nothing was written, so an
/// application is only ever handed, and an edit only ever saved back from, a file of that folder.
pub fn staged_copy(dest: &Path, entry: &str) -> Result<PathBuf> {
    let path = below_dest(dest, entry)?;
    match std::fs::symlink_metadata(&path) {
        Ok(m) if m.is_file() => Ok(path),
        _ => Err(ArchiveError::new("badentry", format!("“{entry}” was not extracted"))),
    }
}

/// `entry` (`/`-separated, as the archive names it) below `dest`, or an error when it is no plain
/// name below it.
pub fn below_dest(dest: &Path, entry: &str) -> Result<PathBuf> {
    let refused = || ArchiveError::new("badentry", format!("“{entry}” is not a name inside the archive's folder"));
    let mut p = dest.to_path_buf();
    for part in entry.split('/') {
        // A colon is an ordinary character in a Linux file name (`12:30.jpg`); on Windows it starts
        // a drive or a stream.
        let windows_only = cfg!(windows) && (part.contains(':') || part.contains('\\'));
        if part.is_empty() || part == "." || part == ".." || windows_only || Path::new(part).is_absolute() {
            return Err(refused());
        }
        p.push(part);
    }
    Ok(p)
}

impl Vfs {
    pub fn new(helper: Helper, cache: PathBuf) -> Self {
        Vfs { helper, cache, state: Mutex::new(State::default()) }
    }

    /// The process-wide instance; its cache lives in `$XDG_RUNTIME_DIR/failbrauwser`.
    pub fn global() -> &'static Vfs {
        static V: OnceLock<Vfs> = OnceLock::new();
        V.get_or_init(|| Vfs::new(Helper::global().clone(), runtime_dir()))
    }

    pub fn helper(&self) -> &Helper {
        &self.helper
    }

    /// The helper that reads `file`: the shared one, or for a drive opened without mounting the one
    /// that holds the open device, opening it first when needed (README: *Drives this computer cannot
    /// mount*).
    fn helper_for(&self, file: &Path) -> Result<Helper> {
        if crate::blockdev::is_device_path(file) { crate::blockdev::helper(file, &self.helper) } else { Ok(self.helper.clone()) }
    }

    /// A private scratch folder below the cache (removed by the caller).
    pub fn scratch_dir(&self, what: &str) -> Result<PathBuf> {
        let base = self.cache.join(what);
        std::fs::create_dir_all(&base).map_err(io_err)?;
        let dir = tempfile::Builder::new().prefix("fb-").tempdir_in(&base).map_err(io_err)?;
        Ok(dir.keep())
    }

    /// Remembers the password of the innermost archive of `loc` (until the program ends), and
    /// drops the listings that were made without it: a locked volume answers the shell of itself,
    /// and the passphrase asked for that shell is only worth having if the file is opened again.
    pub fn set_password(&self, loc: &ArchiveLoc, password: &str) {
        let mut st = self.state.lock().unwrap();
        st.passwords.insert(loc.archive_key(), password.to_string());
        st.listings.retain(|k, _| k.0 != loc.file);
    }

    pub fn has_password(&self, loc: &ArchiveLoc) -> bool {
        self.state.lock().unwrap().passwords.contains_key(&loc.archive_key())
    }

    /// The password of the innermost archive of `loc`: its own, else that of the file on disk.
    fn password_for(&self, loc: &ArchiveLoc) -> Option<String> {
        let st = self.state.lock().unwrap();
        st.passwords.get(&loc.archive_key()).or_else(|| st.passwords.get(&(loc.file.clone(), Vec::new()))).cloned()
    }

    /// The levels leading from the file on disk to the archive `loc` shows, each with the password
    /// of the archive holding it, as the helper reads them in place.
    fn levels(&self, loc: &ArchiveLoc) -> Vec<(String, Option<String>)> {
        (1..=loc.nested.len())
            .map(|depth| {
                let holder = ArchiveLoc { file: loc.file.clone(), nested: loc.nested[..depth - 1].to_vec(), inner: String::new(), force: None };
                (loc.nested[depth - 1].clone(), self.password_for(&holder))
            })
            .collect()
    }

    /// The kind the file on disk is read as, when one was chosen.
    fn force(loc: &ArchiveLoc) -> Option<&str> {
        loc.force.as_deref()
    }

    /// A working copy of the innermost archive of `loc` to change, extracting nested ones: only an
    /// edit needs one, and only an archive whose every container can be changed and holds no
    /// password gets that far (the helper answers the others read-only). Reading never makes one.
    fn working_copy(&self, loc: &ArchiveLoc) -> Result<PathBuf> {
        let mut path = loc.file.clone();
        for depth in 1..=loc.nested.len() {
            let container = ArchiveLoc { file: loc.file.clone(), nested: loc.nested[..depth - 1].to_vec(), inner: String::new(), force: None };
            let pw = self.password_for(&container);
            let key: NestedKey = (loc.file.clone(), loc.nested[..depth].to_vec());
            let parent_stamp = stamp(&path)?;
            let known = self.state.lock().unwrap().nested.get(&key).cloned();
            if let Some((copy, st)) = known {
                if st == parent_stamp && copy.exists() {
                    path = copy;
                    continue;
                }
            }
            let entry = &loc.nested[depth - 1];
            let dir = self.cache.join("nested").join(hash_key(&key));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).map_err(io_err)?;
            // The file on disk is read as the chosen kind; deeper levels are archives found
            // inside it, which are read as themselves.
            let helper = self.helper_for(&path)?;
            match loc.force.as_deref().filter(|_| depth == 1) {
                Some(kind) => helper.extract_as(&path, Some(std::slice::from_ref(entry)), &dir, kind, pw.as_deref())?,
                None => helper.extract(&path, Some(std::slice::from_ref(entry)), &dir, pw.as_deref())?,
            }
            let copy = dir.join(entry);
            if !copy.is_file() {
                return Err(ArchiveError::new("notfound", format!("“{entry}” could not be extracted")));
            }
            self.state.lock().unwrap().nested.insert(key, (copy.clone(), parent_stamp));
            path = copy;
        }
        Ok(path)
    }

    /// Where a location's listing belongs in the cache: the file it was read from, and the kind
    /// it was read as whenever the file on disk itself is what gets read.
    fn listing_key(loc: &ArchiveLoc) -> ListingKey {
        (loc.file.clone(), loc.nested.clone(), loc.force.clone())
    }

    /// The listing of the innermost archive of `loc`. An archive inside an archive is read where it
    /// is (decrypted block by block inside an encrypted volume): nothing is extracted to list it.
    pub fn archive(&self, loc: &ArchiveLoc) -> Result<Arc<Archive>> {
        let st = stamp(&loc.file)?;
        let key = Self::listing_key(loc);
        if let Some((s, a)) = self.state.lock().unwrap().listings.get(&key) {
            if *s == st {
                return Ok(a.clone());
            }
        }
        let pw = self.password_for(loc);
        let helper = self.helper_for(&loc.file)?;
        let listing = if !loc.nested.is_empty() {
            helper.list_nested(&loc.file, Self::force(loc), &self.levels(loc), pw.as_deref())?
        } else {
            match loc.force.as_deref() {
                Some(kind) => helper.list_as(&loc.file, kind, pw.as_deref())?,
                None => helper.list(&loc.file, pw.as_deref())?,
            }
        };
        let archive = Arc::new(Archive { tree: ArchiveTree::build(&listing.entries), format: listing.format, writable: listing.writable, readonly_reason: listing.readonly_reason });
        self.state.lock().unwrap().listings.insert(key, (st, archive.clone()));
        Ok(archive)
    }

    /// The cached listing, without any I/O beyond a stat (for the UI thread).
    pub fn cached(&self, loc: &ArchiveLoc) -> Option<Arc<Archive>> {
        let st = self.state.lock().unwrap();
        let (_, a) = st.listings.get(&Self::listing_key(loc))?;
        Some(a.clone())
    }

    /// After the innermost archive changed, puts it back into its containers, innermost first.
    fn write_back(&self, loc: &ArchiveLoc) -> Result<()> {
        for depth in (1..=loc.nested.len()).rev() {
            let child_key: NestedKey = (loc.file.clone(), loc.nested[..depth].to_vec());
            let child = self.state.lock().unwrap().nested.get(&child_key).map(|x| x.0.clone()).ok_or_else(|| ArchiveError::new("error", "nested archive vanished"))?;
            let parent_loc = ArchiveLoc { file: loc.file.clone(), nested: loc.nested[..depth - 1].to_vec(), inner: String::new(), force: None };
            let parent = self.working_copy(&parent_loc)?;
            let pw = self.password_for(&parent_loc);
            self.helper_for(&parent)?.add(&parent, &[(child, loc.nested[depth - 1].clone())], pw.as_deref())?;
            // Our copy is what the container now holds: no need to extract it again.
            let new_stamp = stamp(&parent)?;
            if let Some(e) = self.state.lock().unwrap().nested.get_mut(&child_key) {
                e.1 = new_stamp;
            }
        }
        Ok(())
    }

    fn edit(&self, loc: &ArchiveLoc, f: impl FnOnce(&Helper, &Path, Option<&str>) -> Result<()>) -> Result<()> {
        let a = self.archive(loc)?;
        if !a.writable {
            return Err(ArchiveError::new("unsupported", a.readonly_reason.clone().unwrap_or_else(|| format!("{} archives cannot be changed.", a.format))));
        }
        let device = crate::blockdev::is_device_path(&loc.file);
        if device {
            // Asked again before every edit: the system may have mounted the drive since it was listed.
            if !loc.nested.is_empty() {
                return Err(ArchiveError::new("unsupported", "Inside a drive opened without mounting, what is found in it opens read-only."));
            }
            if let Some(why) = crate::blockdev::write_refusal(&loc.file) {
                return Err(ArchiveError::new("unsupported", why));
            }
        }
        let backing = self.working_copy(loc)?;
        let helper = self.helper_for(&backing)?;
        let done = f(&helper, &backing, self.password_for(loc).as_deref()).and_then(|()| self.write_back(loc));
        self.drop_working_copies(loc);
        if device {
            self.invalidate(&loc.file);
        }
        done
    }

    /// Removes what earlier versions left in the cache: they extracted every archive inside an
    /// archive there to read it, an encrypted volume's decrypted contents included. Run at start,
    /// before this instance makes a working copy of its own.
    pub fn remove_leftover_copies(&self) -> bool {
        let dir = self.cache.join("nested");
        dir.exists() && std::fs::remove_dir_all(&dir).is_ok()
    }

    /// Removes the working copies an edit of `loc` made: what they held is back in its container.
    fn drop_working_copies(&self, loc: &ArchiveLoc) {
        let mut st = self.state.lock().unwrap();
        for depth in 1..=loc.nested.len() {
            if let Some((copy, _)) = st.nested.remove(&(loc.file.clone(), loc.nested[..depth].to_vec())) {
                if let Some(dir) = copy.ancestors().find(|d| d.parent() == Some(self.cache.join("nested").as_path())) {
                    let _ = std::fs::remove_dir_all(dir);
                }
            }
        }
    }

    /// Adds files or folders from disk; names are full paths inside the archive.
    pub fn add(&self, loc: &ArchiveLoc, items: &[(PathBuf, String)]) -> Result<()> {
        self.edit(loc, |h, b, pw| h.add(b, items, pw))
    }

    /// Removes entries (full paths inside the archive; folders with their contents).
    pub fn remove(&self, loc: &ArchiveLoc, names: &[String]) -> Result<()> {
        self.edit(loc, |h, b, pw| h.remove(b, names, pw))
    }

    pub fn rename(&self, loc: &ArchiveLoc, from: &str, to: &str) -> Result<()> {
        self.edit(loc, |h, b, pw| h.rename(b, from, to, pw))
    }

    pub fn mkdir(&self, loc: &ArchiveLoc, path: &str) -> Result<()> {
        self.edit(loc, |h, b, pw| h.mkdir(b, path, pw))
    }

    /// Extracts entries (full paths) below `dest`, keeping their paths inside the archive.
    /// Returns where each requested entry ended up.
    pub fn extract(&self, loc: &ArchiveLoc, entries: &[String], dest: &Path) -> Result<Vec<PathBuf>> {
        self.extract_into(loc, Some(entries), dest)?;
        Ok(entries.iter().map(|e| dest.join(e)).collect())
    }

    /// Extracts `entries` (everything for `None`) of the archive `loc` shows below `dest`, reading an
    /// archive inside an archive where it is.
    fn extract_into(&self, loc: &ArchiveLoc, entries: Option<&[String]>, dest: &Path) -> Result<()> {
        let pw = self.password_for(loc);
        let helper = self.helper_for(&loc.file)?;
        if !loc.nested.is_empty() {
            return helper.extract_nested(&loc.file, Self::force(loc), &self.levels(loc), entries, dest, pw.as_deref());
        }
        match loc.force.as_deref() {
            Some(kind) => helper.extract_as(&loc.file, entries, dest, kind, pw.as_deref()),
            None => helper.extract(&loc.file, entries, dest, pw.as_deref()),
        }
    }

    /// Extracts everything into `dest_dir`: directly when the archive holds a single top
    /// folder or file (a compressed file becomes that file), else into a new folder named
    /// after the archive. Returns what was created.
    pub fn extract_all(&self, loc: &ArchiveLoc, dest_dir: &Path) -> Result<PathBuf> {
        let a = self.archive(loc)?;
        let tops = a.tree.children("").unwrap_or_default();
        let name = loc.nested.last().map(|n| n.rsplit('/').next().unwrap_or(n).to_string()).unwrap_or_else(|| loc.file.file_name().unwrap_or_default().to_string_lossy().into_owned());
        let stem = strip_archive_extension(&name);
        // Everything goes into a folder that did not exist before; a failed extraction (a
        // wrong password, say) removes it again, so a retry does not land in "name (2)".
        let (target, extract_into) = if tops.len() == 1 && std::fs::symlink_metadata(dest_dir.join(&tops[0].name)).is_err() {
            (dest_dir.join(&tops[0].name), dest_dir.to_path_buf())
        } else {
            let folder = if dest_dir.join(&stem).exists() {
                dest_dir.join(crate::ops::names::free_name(dest_dir, stem.as_ref(), None))
            } else {
                dest_dir.join(&stem)
            };
            std::fs::create_dir_all(&folder).map_err(io_err)?;
            (folder.clone(), folder)
        };
        let opened = self.extract_into(loc, None, &extract_into);
        if let Err(e) = opened {
            if target.is_dir() {
                let _ = std::fs::remove_dir_all(&target);
            } else {
                let _ = std::fs::remove_file(&target);
            }
            return Err(e);
        }
        Ok(target)
    }

    /// Forgets cached listings (e.g. after an external change).
    pub fn invalidate(&self, file: &Path) {
        let mut st = self.state.lock().unwrap();
        st.listings.retain(|k, _| k.0 != file);
    }
}

fn io_err(e: std::io::Error) -> ArchiveError {
    ArchiveError::new("error", e.to_string())
}

/// "photos.tar.gz" → "photos".
pub fn strip_archive_extension(name: &str) -> String {
    let (stem, ext) = crate::ops::names::split_extension(name.as_bytes());
    if ext.is_empty() || stem.is_empty() { name.to_string() } else { String::from_utf8_lossy(stem).into_owned() }
}

/// `$XDG_RUNTIME_DIR/failbrauwser` (private to the user, cleared at logout).
pub fn runtime_dir() -> PathBuf {
    gtk::glib::user_runtime_dir().join("failbrauwser")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_extracted_copy_is_only_handed_out_from_inside_its_folder() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("sub")).unwrap();
        std::fs::write(dir.path().join("sub/a.txt"), "x").unwrap();
        std::fs::write(dir.path().join("top.txt"), "x").unwrap();
        assert_eq!(staged_copy(dir.path(), "sub/a.txt").unwrap(), dir.path().join("sub/a.txt"));
        assert_eq!(staged_copy(dir.path(), "top.txt").unwrap(), dir.path().join("top.txt"));
        for name in ["../evil.txt", "sub/../top.txt", "..", ".", "", "/etc/passwd", "sub/", "sub//a.txt", "./top.txt"] {
            assert!(staged_copy(dir.path(), name).is_err(), "{name:?} is no plain name inside the folder");
        }
        assert!(staged_copy(dir.path(), "sub/gone.txt").is_err(), "nothing was written there");
        assert!(staged_copy(dir.path(), "sub").is_err(), "a folder is no file to open");
    }

    #[test]
    #[cfg(unix)]
    fn names_with_colons_and_backslashes_are_ordinary_on_unix() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["12:30.jpg", "a\\b.txt", "C:x"] {
            std::fs::write(dir.path().join(name), "x").unwrap();
            assert_eq!(staged_copy(dir.path(), name).unwrap(), dir.path().join(name), "{name}");
        }
    }

    #[test]
    #[cfg(unix)]
    fn a_link_in_the_folder_is_not_handed_out() {
        let dir = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink("/etc/passwd", dir.path().join("passwd")).unwrap();
        assert!(staged_copy(dir.path(), "passwd").is_err(), "an archive's link could point anywhere");
    }

    #[test]
    fn archive_extensions_are_stripped() {
        assert_eq!(strip_archive_extension("a.tar.gz"), "a");
        assert_eq!(strip_archive_extension("b.zip"), "b");
        assert_eq!(strip_archive_extension("noext"), "noext");
    }
}
