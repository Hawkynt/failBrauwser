//! The acts themselves: naming a volume, formatting it, and writing or taking away the four files of a
//! device icon (README: *Renaming a volume*, *Formatting a volume*, *Device icons*). Nothing here runs where
//! `refusal` or `icon_refusal` says it must not, and no act needs the window that
//! asked for it to hold any rights: the privileged half of every one of them is this program's own file
//! started again as the administrator, told by `--outcome <path>` which file to write its answer into; the
//! window waits for that run and reads the file back (docs\WINDOWS.md). A consent prompt that is closed without
//! agreeing is a no-op: the privileged run never starts and the volume stays as it was.
//!
//! The format tool started by the privileged run is deliberately **not** a reading client: a format that
//! was half-written must not be cut short because some window of ours closed (docs\TOOL-STARTS.md), so
//! that one start goes through no funnel at all — only through the hidden-window rule.

#[cfg(any(windows, test))]
use super::{Target, format_argv};
/// The shape of a switch's allowed values, which is what the privileged guard reads the table by.
#[cfg(windows)]
use super::Values;
#[cfg(any(windows, test))]
use super::carried_name;
#[cfg(windows)]
use super::{accepted, tool_file_systems};
use super::{FormatOption, FileSystem, NamePlan, Shape, Value, holds_our_own_image, icon, name_plan, refusal};
use crate::drives::Volume;
use std::path::{Path, PathBuf};

/// The flag this program's own file is started with to write a volume's name as the administrator.
pub const RENAME: &str = "--rename-volume";
/// …and to format one.
pub const FORMAT: &str = "--format";
/// …to write the four files of a device icon onto one volume,
pub const ICON: &str = "--device-icon";
/// …and to take them away again.
pub const UNICON: &str = "--remove-device-icon";
/// The flag that names, to a format run, the volume name its tool's own switch refuses to take — the one
/// argument of the format act that is no switch, because `/V:` answers *invalid parameter* for a value
/// holding a space (measured; README). The run writes that name itself once the format has worked.
pub const NAME: &str = "--volume-name";
/// The flag telling a format run to mark the new root so that the files added afterwards are encrypted —
/// the one thing this machine's format tool names no switch for. Like [`NAME`] it is no switch, and it is
/// taken out of the list before the tool starts; the run asks this machine's own encryption tool for the
/// mark once the format answered success (README: *Formatting a volume*).
pub const ENCRYPT: &str = "--encrypt-root";
/// The flag naming the file the privileged run writes its answer into.
pub const OUTCOME: &str = "--outcome";
/// The seam `src\links\helper.rs` already uses: it names another program to start this one through, so a
/// scenario never asks for rights and never shows a consent dialog.
pub const SEAM: &str = "FAILBRAUWSER_ELEVATE";

/// What naming a volume answers: the name the volume's own label carries from then on, and the words the act
/// tells — which say whether the longer name the volume is *called* stands pinned in the two text files.
#[derive(Debug)]
pub struct Named {
    pub label: String,
    pub words: String,
}

/// The name of one volume: the gate first, then the plan that settles what the file system can hold, then the
/// label, then the pair of text files that carries a name the label cannot hold. The plan is what the caller
/// needs afterwards, because the window shows the short variant beside the entry before anything is written.
pub fn rename(volume: &Volume, name: &str) -> Result<Named, String> {
    if let Some(why) = refusal(volume) { return Err(format!("This volume cannot be renamed: {why}.")); }
    let fs = FileSystem::parse(&volume.fs_type).ok_or_else(|| format!("failBrauwser names no volume label for the file system {} of “{}”.", volume.fs_type, volume.title()))?;
    let plan = name_plan(fs, name)?;
    // The label first, then the pair that carries the name the label is too short for. Where the rights are
    // what is missing, the one privileged run is handed both halves, so naming a volume answers one consent
    // dialog and not two (docs\TOOL-STARTS.md).
    #[cfg(windows)]
    let words = match crate::win::storage::set_label(&volume.device, &plan.label) {
        Ok(()) => named_words(&plan.label, &name_pins_at(volume, &plan)),
        Err(5) => elevated(RENAME, &admin_rename_arguments(volume, fs, name, &plan.label))?,
        Err(code) => return Err(format!("Windows refused the new name (win32 {code}).")),
    };
    #[cfg(not(windows))]
    let words = elevated(RENAME, &admin_rename_arguments(volume, fs, name, &plan.label))?;
    Ok(Named { label: plan.label, words })
}

/// The words one naming act answers with: the name the volume carries, and what became of the pair that
/// carries the longer one. Nothing is appended where there was nothing to say.
fn named_words(label: &str, pin: &str) -> String {
    let head = if label.trim().is_empty() { "The volume carries no name of its own".to_string() } else { format!("The volume's name is now {label}") };
    if pin.is_empty() { format!("{head}.") } else { format!("{head}. {pin}.") }
}

/// The pair of text files a name needs, at the folder this volume names: written, refreshed, taken back, or
/// named as impossible where the volume names no folder at all (README: *Renaming a volume*).
fn name_pins_at(volume: &Volume, plan: &NamePlan) -> String {
    pin_sentence(root_of(volume).map(|root| root.display().to_string()).unwrap_or_default().as_str(), &volume.drive_name, plan)
}

/// The same sentence from the words a privileged run was handed, so both halves of one rename tell it the
/// same way: the folder it may write into (empty where the volume names none), the model the device
/// description is drawn from, and the plan the name settled to.
fn pin_sentence(folder: &str, model: &str, plan: &NamePlan) -> String {
    if folder.trim().is_empty() {
        return if plan.pinned { "The volume names no folder to write the pin into, so nothing carries the longer name".into() } else { String::new() };
    }
    let both = format!("{} and {}", icon::AUTORUN, icon::DESKTOP);
    match icon::name_pins(Path::new(folder), model, plan) {
        Ok(icon::Pins::Stood { .. }) if plan.pinned => format!("The longer name it is called stands pinned in {both}"),
        Ok(icon::Pins::Stood { .. }) => format!("{both} were refreshed to the name the volume carries"),
        Ok(icon::Pins::Taken { .. }) => format!("{both} of ours were taken back, since nothing of ours pins a longer name any more"),
        Ok(icon::Pins::Nothing) => String::new(),
        Err(why) => format!("The name it is called could not be pinned: {why}"),
    }
}

/// What the privileged rename is handed: the target the label is written at, the label the plan settled on,
/// the file system's word, the folder the pin goes into (empty where the volume names none), the name as it
/// was typed, and the model the device description names. One run, both halves.
fn admin_rename_arguments(volume: &Volume, fs: FileSystem, typed: &str, label: &str) -> Vec<String> {
    vec![volume.device.clone(), label.into(), fs.word().into(), root_of(volume).map(|root| root.display().to_string()).unwrap_or_default(), typed.into(), volume.drive_name.clone()]
}

/// The format of one volume: the gate first, then the closed command, then the privileged run of this
/// program's own file. The words that come back are the format tool's own, so a refusal is the machine's
/// and never an invented one. Over there a format is a choice of tool and its switches instead
/// ([`format_with`]).
#[cfg(windows)]
pub fn format(volume: &Volume, fs: FileSystem, chosen: &[(FormatOption, Value)]) -> Result<String, String> {
    if let Some(why) = refusal(volume) { return Err(format!("This volume cannot be formatted: {why}.")); }
    let image = std::env::current_exe().map_err(|e| format!("failBrauwser cannot name its own file: {e}"))?;
    if holds_our_own_image(volume, &image) { return Err("This volume holds the file failBrauwser runs from, so formatting it here would end this program mid-format.".into()); }
    let arguments = {
        let named = tool_file_systems().iter().map(|known| known.word().to_string()).collect::<Vec<_>>();
        if !accepted(volume, &named).contains(&fs) { return Err(format!("{} is not offered for “{}”.", fs.word(), volume.title())); }
        let Some(target) = Target::of(volume) else { return Err("This volume has no drive letter to format.".into()) };
        // Past the tool's measured band the machine's own storage engine carries FAT32 (README: the engine
        // paragraph of *Formatting a volume*), and it is asked with a list of its own closed set; the engine
        // method takes no name parameter at all, so a chosen name always travels as the act's own argument.
        let arguments = if fs.via_engine(target.size) { carry_engine_name(engine_format_arguments(volume, fs, chosen)?, fs, chosen)? } else { carry_name(format_argv(target, fs, chosen)?, fs, chosen)? };
        carry_mark(arguments, chosen)?
    };
    let answer = elevated(FORMAT, &arguments)?;
    Ok(format_words(volume, fs.word(), chosen, &answer))
}

/// A format over there as the window hands it over: the program, every switch chosen with the value given
/// for it, the name typed, and the shape of the device icon where its box was ticked (README: *Over there
/// every mkfs this machine has, with every option it names*).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ToolChoice {
    pub program: String,
    pub picks: Vec<(String, Option<String>)>,
    pub name: String,
    pub icon: Option<Shape>,
}

/// The format of one volume over there: the gate, the command of the chosen tool, and the privileged run of
/// this program's own file, which asks that tool for its switches again before it starts it.
#[cfg(not(windows))]
pub fn format_with(volume: &Volume, choice: &ToolChoice) -> Result<String, String> {
    if let Some(why) = refusal(volume) { return Err(format!("This volume cannot be formatted: {why}.")); }
    let image = std::env::current_exe().map_err(|e| format!("failBrauwser cannot name its own file: {e}"))?;
    if holds_our_own_image(volume, &image) { return Err("This volume holds the file failBrauwser runs from, so formatting it here would end this program mid-format.".into()); }
    let (word, arguments) = tool_format_arguments(volume, choice)?;
    let answer = elevated(FORMAT, &arguments)?;
    let mut chosen = vec![(FormatOption::VolumeName, Value::Text(choice.name.clone()))];
    if let Some(shape) = choice.icon { chosen.push((FormatOption::DeviceIcon, Value::Text(shape.asset().to_string()))); }
    Ok(format_words(&unmounted(volume), &word, &chosen, &answer))
}

/// The volume as the privileged run leaves it over there: the same device, mounted nowhere, since that run
/// unmounts every folder of the device before the tool writes it — the folders the volume named are gone.
#[cfg(not(windows))]
fn unmounted(volume: &Volume) -> Volume {
    Volume { mount_points: Vec::new(), ..volume.clone() }
}

/// The command of a format over there, and the word of the file system it writes. The device answers first,
/// in words that are the same on every machine, then the tool, then the switches: each one chosen has to be
/// one the tool's own usage names, and the name typed travels as the tool's own label switch — shortened to
/// what a file system this program knows can hold, whose longer name the pin then carries.
#[cfg_attr(windows, allow(dead_code))]
pub fn tool_format_arguments(volume: &Volume, choice: &ToolChoice) -> Result<(String, Vec<String>), String> {
    if volume.device.is_empty() { return Err("this volume names no device to format".into()); }
    if !Path::new(&volume.device).exists() { return Err(format!("{} is no device this machine has to format", volume.device)); }
    let tool = super::mkfs::find(&choice.program).ok_or_else(|| format!("{} is not on this machine's path, so it is not offered here", choice.program))?;
    let rows = super::mkfs::rows(&tool);
    Ok((tool.word(), command_of(&tool, &rows, volume, choice)?))
}

/// The command of one format with that tool and the rows it answered with.
fn command_of(tool: &super::mkfs::Tool, rows: &[super::mkfs::Row], volume: &Volume, choice: &ToolChoice) -> Result<Vec<String>, String> {
    let mut picks = choice.picks.clone();
    if let Some((switch, _)) = picks.iter().find(|(switch, _)| !rows.iter().any(|row| row.names(switch))) {
        return Err(format!("{switch} is not a switch {}'s own usage names", tool.program));
    }
    let typed = choice.name.trim();
    if !typed.is_empty() {
        let label = match tool.known() { Some(fs) => name_plan(fs, typed)?.label, None => typed.to_string() };
        if !label.is_empty() {
            let row = super::mkfs::label_row(rows).ok_or_else(|| format!("{} names no switch for a volume label, so the format cannot name the volume; leave the name empty", tool.program))?;
            picks.retain(|(switch, _)| !row.names(switch));
            picks.push((super::mkfs::spelling(row).to_string(), Some(label)));
        }
    }
    let command = super::mkfs::command_with(rows, &tool.program, &picks, &volume.device);
    super::mkfs::guard(&command, rows)?;
    Ok(command)
}

/// The words one format answers: the format tool's own, joined with those of the device-icon act when the
/// page had its box ticked. That box is a second act on the volume that now holds the new file system, so it
/// runs after the format worked, against the name typed on the page and the file system just written — the
/// record of the volume still names what it was before. A failure of the icon is told beside a format that did
/// work instead of hiding it. An unticked box leaves the tool's words at the head of the answer and writes the
/// pair of text files that carries a name the label the tool wrote is too short for — pinning is the naming
/// act's work, not the icon's (README: *Formatting a volume*, *Renaming a volume*).
fn format_words(volume: &Volume, fs: &str, chosen: &[(FormatOption, Value)], tool: &str) -> String {
    let typed = chosen.iter().find(|(option, _)| *option == FormatOption::VolumeName).map(|(_, value)| match value { Value::Text(name) => name.as_str(), _ => "" }).unwrap_or("");
    let Some(shape) = chosen.iter().find(|(option, _)| *option == FormatOption::DeviceIcon).and_then(|(_, value)| match value { Value::Text(asset) => Shape::parse(asset), _ => None }) else {
        let pin = name_pins_at(volume, &name_words(fs, typed));
        return if pin.is_empty() { tool.into() } else { format!("{tool}\n{pin}") };
    };
    match create_icon(volume, fs, shape, typed) {
        Ok(words) => format!("{tool}\n{words}"),
        Err(why) => format!("{tool}\nThe volume was formatted; its device icon was not written: {why}"),
    }
}

/// The command of a format with the one name its tool's own switch cannot carry. The switches of the table
/// stay as they were built, and a name the tool would refuse is handed over as [`NAME`] instead, so the tool
/// is never started with an argument it rejects and the same privileged run writes that name afterwards.
#[cfg(any(windows, test))]
fn carry_name(arguments: Vec<String>, fs: FileSystem, chosen: &[(FormatOption, Value)]) -> Result<Vec<String>, String> {
    let Some(label) = carried_name(fs, chosen)? else { return Ok(arguments) };
    let mut carried = arguments;
    carried.extend([NAME.into(), label]);
    Ok(carried)
}

/// The command of a format with the encryption mark asked for. One flag names it, because the mark is no
/// switch of the format tool; a page that did not ask for it contributes nothing at all, so nothing is ever
/// marked without being asked.
#[cfg(any(windows, test))]
fn carry_mark(arguments: Vec<String>, chosen: &[(FormatOption, Value)]) -> Result<Vec<String>, String> {
    let mut carried = arguments;
    if chosen.iter().any(|(option, value)| *option == FormatOption::Encryption && *value == Value::On) { carried.push(ENCRYPT.into()); }
    Ok(carried)
}

/// What the mark is asked of, and how: this machine's own encryption tool, the root spelled **with its
/// trailing backslash**. Measured 2026-11-23, that spelling is what marks the folder itself — answering
/// *the directory is set up to encrypt new files* — while the same path without it was read as a name
/// inside the folder above and refused as one.
#[cfg_attr(not(windows), allow(dead_code))]
fn encryption_arguments(letter: char) -> [String; 2] {
    ["/E".into(), format!("{}:\\", letter.to_ascii_uppercase())]
}

/// The program that writes a volume's name there, and where the name goes among its arguments. The tools'
/// documented shape, never run here; a file system with no named tool is refused rather than guessed at.
pub fn label_arguments(fs: FileSystem, device: &str, label: &str) -> Option<Vec<String>> {
    match fs {
        FileSystem::Ntfs => Some(vec!["ntfslabel".into(), device.into(), label.into()]),
        FileSystem::ExFat => Some(vec!["exfatlabel".into(), device.into(), label.into()]),
        FileSystem::Fat | FileSystem::Fat32 => Some(vec!["mlabel".into(), format!("-i{device}"), format!("::{label}")]),
        FileSystem::Udf | FileSystem::ReFs => None,
    }
}

/// The words that stand when this volume gets no device icon, or nothing where it could. The verbs write
/// files and nothing else, so what is refused is a volume that refuses writes and a volume naming no folder
/// to write into (README: *Device icons*).
pub fn icon_refusal(volume: &Volume) -> Option<String> {
    if volume.read_only { return Some("This volume gets no device icon: the volume is read-only.".into()); }
    if root_of(volume).is_none() { return Some(NO_FOLDER.to_string()); }
    None
}

/// The words naming a volume with nowhere to write.
const NO_FOLDER: &str = "This volume gets no device icon: it names no folder to write the four files into.";

/// The four files of one device icon on a volume (README: *Device icons*): the shape the window named, the
/// model and size the machine reported, and the name the volume is called. The two text files pin that name
/// only where the file system holds something shorter, which is the same rule the rename follows. Where the
/// rights are what is missing, the same write is asked of this program's own file run as the administrator,
/// and a prompt that is closed without agreeing leaves the volume as it was. `fs` names the file system the
/// name is settled against: the record's own word for the two verbs, and the one just written for a format,
/// whose record still says what the volume was before it.
pub fn create_icon(volume: &Volume, fs: &str, shape: Shape, name: &str) -> Result<String, String> {
    if let Some(why) = icon_refusal(volume) { return Err(why); }
    let Some(root) = root_of(volume) else { return Err(NO_FOLDER.into()) };
    match icon::create(&root, shape, &volume.drive_name, device_size(volume), &name_words(fs, name)) {
        Ok(written) => Ok(creation_words(&written, &root)),
        Err(why) if why.denied => elevated(ICON, &icon_arguments(volume, fs, shape, name)),
        Err(why) => Err(why.text),
    }
}

/// Taking a device icon away from a volume: the two text files of ours and the image files they name, and
/// nothing else. An `autorun.inf` or `desktop.ini` carrying no marker of ours keeps every byte, and the
/// answer names what was kept (README: *Device icons*).
pub fn remove_icon(volume: &Volume) -> Result<String, String> {
    if let Some(why) = icon_refusal(volume) { return Err(why); }
    let Some(root) = root_of(volume) else { return Err(NO_FOLDER.into()) };
    match icon::remove(&root) {
        Ok(gone) => Ok(removal_words(&gone, &root)),
        Err(why) if why.denied => elevated(UNICON, &unicon_arguments(volume)),
        Err(why) => Err(why.text),
    }
}

/// What the privileged create is handed: the folder, the shape by the name its picture carries, the model and
/// the size the words are drawn from, the name to pin, and the file system that bounds that name. Every word
/// the child needs to draw the same picture is here, so it asks no window anything.
pub fn icon_arguments(volume: &Volume, fs: &str, shape: Shape, name: &str) -> Vec<String> {
    vec![root_of(volume).map(|root| root.display().to_string()).unwrap_or_default(), shape.asset().to_string(), volume.drive_name.clone(), device_size(volume).to_string(), name.to_string(), fs.to_string()]
}

/// …and what the privileged removal is handed: the folder whose two text files are read.
pub fn unicon_arguments(volume: &Volume) -> Vec<String> {
    vec![root_of(volume).map(|root| root.display().to_string()).unwrap_or_default()]
}

/// The folder the four files go into: where the volume is mounted, or on this machine the root of the letter
/// it is named by — which is what a volume is right after it was formatted, before its record is read again.
fn root_of(volume: &Volume) -> Option<PathBuf> {
    if let Some(mount) = volume.mount_point() { return Some(mount.clone()); }
    #[cfg(windows)]
    if let Some(target) = Target::of(volume) { return Some(PathBuf::from(format!("{}:\\", target.letter.to_uppercase()))); }
    None
}

/// The size the picture prints: the device's own, which is what the packaging states, and the volume's where
/// the machine names no device of its own.
fn device_size(volume: &Volume) -> u64 {
    if volume.drive_size > 0 { volume.drive_size } else { volume.size }
}

/// The name the two text files carry, settled by the same rule the rename follows. Where the file system is
/// one this program names no limit for, the name is carried as it stands, because nothing shortens it; where
/// the name is one no file system would hold, nothing is pinned rather than a name that would be lost.
fn name_words(fs: &str, name: &str) -> NamePlan {
    match FileSystem::parse(fs).and_then(|fs| name_plan(fs, name).ok()) {
        Some(plan) => plan,
        None => NamePlan { label: String::new(), called: String::new(), pinned: false },
    }
}

/// The words a finished create answers with: the folder and the files that stand there.
fn creation_words(written: &icon::Written, root: &Path) -> String {
    format!("The device icon stands on {}: {}.", root.display(), written.files.join(", "))
}

/// The words a finished removal answers with, naming what was kept and why.
fn removal_words(gone: &icon::Removed, root: &Path) -> String {
    let taken = if gone.deleted.is_empty() { "Nothing".into() } else { gone.deleted.join(", ") };
    let kept = if gone.kept.is_empty() { "nothing of ours was there".into() } else { format!("{} kept, because nothing of ours marks them", gone.kept.join(", ")) };
    format!("{taken} taken away from {}; {kept}.", root.display())
}

/// The four files as the administrator: the folder, the shape by its asset name, the model, the size, the
/// name and the file system's word. The name is settled here by the same rule as in the window, so the child
/// writes the files the window showed.
fn run_icon(arguments: &[String]) -> Result<String, String> {
    let (Some(root), Some(asset), Some(model), Some(bytes), Some(name), Some(fs)) = (arguments.first(), arguments.get(1), arguments.get(2), arguments.get(3), arguments.get(4), arguments.get(5)) else {
        return Err("A folder, a shape, a model, a size, a name and a file system are needed to write a device icon.".into());
    };
    let Some(shape) = Shape::parse(asset) else { return Err(format!("{asset:?} names no device shape.")) };
    let Ok(bytes) = bytes.parse::<u64>() else { return Err(format!("{bytes:?} is no size in bytes.")) };
    icon::create(Path::new(root), shape, model, bytes, &name_words(fs, name)).map(|written| creation_words(&written, Path::new(root))).map_err(|why| why.text)
}

/// The removal as the administrator, reading the same marker and deleting by nothing else.
fn run_unicon(arguments: &[String]) -> Result<String, String> {
    let Some(root) = arguments.first() else { return Err("The folder of a device icon is needed.".into()) };
    icon::remove(Path::new(root)).map(|gone| removal_words(&gone, Path::new(root))).map_err(|why| why.text)
}

/// The file one act of one instance answers into: named for the act and for this process, so two windows
/// cannot answer into each other's file.
/// On Linux it lies in the user's own runtime folder (mode 0700), never in the shared `/tmp`, where
/// another account could put a link under that predictable name for the privileged run to write through.
pub fn outcome_path(act: &str) -> PathBuf {
    #[cfg(not(windows))]
    let dir = {
        let dir = gtk::glib::user_runtime_dir().join("failbrauwser");
        let _ = std::fs::create_dir_all(&dir);
        dir
    };
    #[cfg(windows)]
    let dir = std::env::temp_dir();
    dir.join(format!("failbrauwser-{act}-{}.out", std::process::id()))
}

/// Writes the answer as a new file: never through a link and never into a file that is already there
/// (the window takes the old one away before it starts the privileged run).
fn write_outcome(path: &str, text: &str) -> std::io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW).mode(0o600);
    }
    let mut file = options.open(path)?;
    // The run that writes this is the administrator's and the window that reads it is not: the file goes to
    // whoever owns the folder it lies in, which is the user's own runtime folder.
    #[cfg(unix)]
    if let Some(folder) = Path::new(path).parent().and_then(|folder| std::fs::metadata(folder).ok())
        && let Some((uid, gid)) = answer_owner(unsafe { libc::geteuid() }, &folder) {
        std::os::unix::fs::fchown(&file, Some(uid), Some(gid))?;
    }
    std::io::Write::write_all(&mut file, text.as_bytes())
}

/// Who an answer file is handed to: the owner of its folder, where this run is the administrator — the only
/// one who may hand a file over — and nobody where the file is already the reader's own.
#[cfg(unix)]
fn answer_owner(euid: u32, folder: &std::fs::Metadata) -> Option<(u32, u32)> {
    use std::os::unix::fs::MetadataExt;
    (euid == 0).then(|| (folder.uid(), folder.gid()))
}

/// The folders a device is mounted at, as the kernel's mount table names them: where the device itself is
/// the source, and for a whole disk where one of its partitions is (`sdb1` of `sdb`, `mmcblk0p1` of
/// `mmcblk0`). `resolve` names the device a source stands for, since a source may be a link to it. The table
/// escapes a space, a tab, a newline and a backslash in a folder's name as three octal digits.
#[cfg_attr(windows, allow(dead_code))]
fn mounts_of(device: &str, table: &str, resolve: impl Fn(&str) -> String) -> Vec<PathBuf> {
    let partition_of = |source: &str| {
        let Some(rest) = source.strip_prefix(device) else { return false };
        let digits = if device.ends_with(|c: char| c.is_ascii_digit()) { rest.strip_prefix('p').unwrap_or("") } else { rest };
        !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit())
    };
    table.lines().filter_map(|line| {
        let mut fields = line.split_whitespace();
        let (source, folder) = (fields.next()?, fields.next()?);
        let source = resolve(&unescape_mount(source));
        (source == device || partition_of(&source)).then(|| PathBuf::from(unescape_mount(folder)))
    }).collect()
}

/// A field of the mount table with its `\ooo` escapes turned back into the characters they stand for.
#[cfg_attr(windows, allow(dead_code))]
fn unescape_mount(field: &str) -> String {
    let bytes = field.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'\\' && at + 3 < bytes.len() && bytes[at + 1..at + 4].iter().all(|b| (b'0'..=b'7').contains(b)) {
            out.push((bytes[at + 1] - b'0') * 64 + (bytes[at + 2] - b'0') * 8 + (bytes[at + 3] - b'0'));
            at += 4;
        } else {
            out.push(bytes[at]);
            at += 1;
        }
    }
    String::from_utf8_lossy(&out).to_string()
}

/// Every mount of the device taken away before a tool writes it, by the administrator's own `umount`: every
/// mkfs refuses a mounted device, and the window has already asked whether everything on it may go. A mount
/// that will not go — a folder still in use — is the answer, in `umount`'s own words, and nothing is written.
#[cfg(not(windows))]
fn unmount_all(device: &str) -> Result<(), String> {
    let device = std::fs::canonicalize(device).map(|path| path.to_string_lossy().to_string()).unwrap_or_else(|_| device.to_string());
    let table = std::fs::read_to_string("/proc/self/mounts").unwrap_or_default();
    let resolve = |source: &str| if source.starts_with('/') { std::fs::canonicalize(source).map(|path| path.to_string_lossy().to_string()).unwrap_or_else(|_| source.to_string()) } else { source.to_string() };
    // The deepest first, so a mount inside another one is gone before the one that holds it.
    let mut folders = mounts_of(&device, &table, resolve);
    folders.sort_by_key(|folder| std::cmp::Reverse(folder.components().count()));
    for folder in folders {
        run_tool_as_read(&["umount".to_string(), folder.to_string_lossy().to_string()]).map_err(|why| format!("{} is still in use at {}, so nothing was written: {why}", device, folder.display()))?;
    }
    Ok(())
}

/// The answer of a privileged run: whether the act worked, and the words that go with it.
pub fn outcome_text(ok: bool, text: &str) -> String {
    format!("{}\n{}", if ok { "ok" } else { "no" }, text)
}

/// The same answer read back: the first line is the verdict, everything after it the words.
pub fn read_outcome(text: &str) -> (bool, String) {
    let (head, rest) = text.split_once('\n').unwrap_or((text, ""));
    (head.trim() == "ok", rest.trim_matches('\r').to_string())
}

/// The arguments the privileged run is started with: the act first, then the file its answer goes into,
/// then what the act is to do.
pub fn elevated_arguments(act: &str, outcome: &Path, arguments: &[String]) -> Vec<String> {
    let mut out = vec![act.into(), OUTCOME.into(), outcome.display().to_string()];
    out.extend(arguments.iter().cloned());
    out
}

/// Where an argument list the privileged run was started with splits into the answer file and the act.
/// Started without the flag, the act still runs — it simply has nowhere to write, and the window says so
/// rather than guessing at an answer.
pub fn split_arguments(args: &[String]) -> (Option<String>, Vec<String>) {
    match args.iter().position(|arg| arg == OUTCOME) {
        Some(at) if at + 1 < args.len() => (args.get(at + 1).cloned(), args.iter().enumerate().filter(|(n, _)| *n != at && *n != at + 1).map(|(_, arg)| arg.clone()).collect()),
        _ => (None, args.to_vec()),
    }
}

/// Whether this program's own file was started to do one of the acts: the start routes exactly these flags to
/// [`execute`] before a window, a setting or a reading client exists, and a flag answered there but missed at
/// the start opens the program on screen instead of doing the act — which leaves the waiting window reading
/// back an answer file that never gets written.
pub fn is_act(argument: Option<&str>) -> bool {
    matches!(argument, Some(RENAME) | Some(FORMAT) | Some(ICON) | Some(UNICON))
}

/// The privileged half, run by this program's own file as the administrator: the act is done here and its
/// answer written to the file `--outcome` named. `main` routes every flag of [`is_act`] here before any window
/// is built, so this run holds no display, no settings and no reading clients.
pub fn execute(args: &[String]) -> i32 {
    let (outcome, rest) = split_arguments(args);
    let answer = match rest.first().map(String::as_str) {
        Some(RENAME) => write_label_as_admin(&rest[1..]),
        Some(FORMAT) => run_format(&rest[1..]),
        Some(ICON) => run_icon(&rest[1..]),
        Some(UNICON) => run_unicon(&rest[1..]),
        other => Err(format!("Nothing to answer for {:?}.", other.unwrap_or_default())),
    };
    let (ok, text) = match answer {
        Ok(text) => (true, text),
        Err(text) => (false, text),
    };
    if let Some(path) = outcome.filter(|path| !path.is_empty()) {
        // The file is the whole answer: a refusal is written into it as well, so that the window never has
        // to tell a refused act apart from a run that never started.
        let _ = write_outcome(&path, &outcome_text(ok, &text));
    }
    if ok { 0 } else { 1 }
}

/// The name as the administrator: the target the label is written at, the label, the file system's word, the
/// folder the pin of a long name goes into (empty where the volume names none), the name as it was typed, and
/// the model the device description is drawn from. The label and the pin are one run, so a naming act never
/// asks for consent twice (README: *Renaming a volume*).
fn write_label_as_admin(arguments: &[String]) -> Result<String, String> {
    let (Some(target), Some(label)) = (arguments.first(), arguments.get(1)) else { return Err("A volume and its new name are needed.".into()) };
    let (folder, typed, model) = (arguments.get(3).map(String::as_str).unwrap_or_default(), arguments.get(4).map(String::as_str).unwrap_or_default(), arguments.get(5).map(String::as_str).unwrap_or_default());
    let pin = |fs: FileSystem| pin_sentence(folder, model, &name_words(fs.word(), typed));
    #[cfg(windows)]
    {
        let fs = FileSystem::parse(arguments.get(2).map(String::as_str).unwrap_or_default()).ok_or_else(|| "The file system whose label limit bounds the name was not named.".to_string())?;
        crate::win::storage::set_label(target, label).map(|()| named_words(label, &pin(fs))).map_err(|code| format!("Windows refused the new name (win32 {code})."))
    }
    #[cfg(not(windows))]
    {
        let fs = FileSystem::parse(arguments.get(2).map(String::as_str).unwrap_or_default()).ok_or_else(|| "The file system whose name tool to use was not named.".to_string())?;
        let tool = label_arguments(fs, target, label).ok_or_else(|| format!("no program is named that writes the name of a {} volume there.", fs.word()))?;
        run_tool_as_read(&tool).map(|words| format!("{words}\n{}", named_words(label, &pin(fs))))
    }
}

/// The format itself, run by the privileged instance: the volume by its letter and then only switches of
/// the table. The list is checked here again, because the privileged run is a separate start and its
/// arguments travelled through the machine's command line: a list naming no drive letter, or carrying
/// anything that is no switch, never reaches the tool.
fn run_format(arguments: &[String]) -> Result<String, String> {
    let (with_name, named) = take_carried_name(arguments)?;
    let (command, mark) = take_carried_mark(&with_name)?;
    #[cfg(windows)]
    {
        // The marker at the head of the switches is the act's own: it sends the privileged run to this
        // machine's storage engine instead of to a tool (README: the engine paragraph of *Formatting a
        // volume*), and each half is guarded by its own closed set.
        let engine = command.get(1).map(String::as_str) == Some("/ENGINE");
        if engine { guard_engine_command(&command)?; } else { guard_command(&command)?; }
        // Asked by its own file name: a start without an extension gets `.exe` appended, and the tool on
        // this build is `format.com` (measured; docs\TOOL-STARTS.md). The engine is no tool: the elevated
        // self asks it directly, and the engine's answer is this run's answer.
        let words = if engine { engine_run(&command)? } else { act_tool("format.com", &command)? };
        let letter = command[0].as_bytes()[0] as char;
        let root = format!("{}:\\", command[0][..1].to_uppercase());
        let words = name_written_after(words, named.as_deref(), |label| crate::win::storage::set_label(&root, label).map(|()| format!("The volume's name is now {label}.")).map_err(|code| format!("Windows refused the new name (win32 {code}).")))?;
        if !mark { return Ok(words); }
        Ok(mark_encrypted(words, letter))
    }
    #[cfg(not(windows))]
    {
        if mark { return Err("no program this feature names writes an encryption mark over there, so the mark is not offered there".into()); }
        // Over there the name travels as the tool's own label switch, never as an argument of the act.
        if named.is_some() { return Err(format!("{NAME} is not taken over there: the tool's own label switch carries the name.")); }
        let Some(program) = command.first() else { return Err("No format command was given.".into()) };
        // The program is looked up again here, by its name, among the format programs this machine has —
        // never started from a path that travelled through the command line — and asked for its usage
        // again, since that usage is the switch list and this run does not trust a copy of it (README:
        // *Formatting a volume*).
        let tool = super::mkfs::find(program).filter(|tool| tool.program == *program).ok_or_else(|| format!("{program:?} is not a format program this machine has."))?;
        super::mkfs::guard(&command, &super::mkfs::named_switches(&tool))?;
        unmount_all(command.last().map(String::as_str).unwrap_or_default())?;
        let mut run = command.clone();
        run[0] = tool.path.to_string_lossy().to_string();
        run_tool_as_read(&run)
    }
}

/// The list the privileged run was handed, split into the command the tool is started with and the name it
/// writes itself. `--volume-name` is the one argument of a format that names no switch, and it is checked
/// here again because the arguments travelled through the machine's command line: no name after the flag, a
/// name that reads as a switch, one holding a control character, or the flag more than once, and the whole
/// list is refused before the tool exists.
fn take_carried_name(arguments: &[String]) -> Result<(Vec<String>, Option<String>), String> {
    let Some(at) = arguments.iter().position(|argument| argument == NAME) else { return Ok((arguments.to_vec(), None)) };
    let label = arguments.get(at + 1).ok_or_else(|| format!("{NAME} was named without a name after it."))?;
    if label.is_empty() { return Err(format!("{NAME} was named without a name after it.")); }
    if label.starts_with(['-', '/']) { return Err(format!("what {NAME} names reads as a switch: {label:?}.")); }
    if label.chars().any(char::is_control) { return Err(format!("the name {NAME} carries holds a control character: {label:?}.")); }
    if arguments.iter().skip(at + 1).any(|argument| argument == NAME) { return Err(format!("{NAME} was named more than once.")); }
    Ok((arguments.iter().enumerate().filter(|(n, _)| *n != at && *n != at + 1).map(|(_, argument)| argument.clone()).collect(), Some(label.clone())))
}

/// The command the privileged run will start the format tool with, checked against the **table** rather than
/// against the shape of a switch. The list travelled through the machine's command line on its way to a run
/// that holds the administrator's rights, so a switch the table never named for this file system, a value
/// outside the values that option names for it, and a file-system word the table has none of are each refused
/// here, before a tool exists at all. The volume by its letter is the list's first argument, `/FS:` names the
/// file system the rest are checked against, and `/Y` is this feature's own rule that the tool never prompts.
#[cfg(windows)]
fn guard_command(command: &[String]) -> Result<(), String> {
    if command.first().map(String::as_str).filter(|target| is_drive_letter(target)).is_none() {
        return Err(format!("The format command must name the volume by its drive letter, and not {:?}.", command.first().map(String::as_str).unwrap_or_default()));
    }
    for argument in command.iter().skip(1) {
        if !argument.starts_with('/') || argument.contains('"') || argument.chars().any(char::is_control) { return Err(format!("{argument:?} is not a switch of the format table.")); }
    }
    // Exactly one file system, named: it is what the rest of the list is checked against, and a list naming
    // two of them is not a command this feature built.
    let words: Vec<String> = command.iter().skip(1).filter(|argument| argument.starts_with("/FS:")).map(|argument| argument[4..].to_string()).collect();
    let [word] = words.as_slice() else { return Err(format!("The format command must name one file system to check its switches against, and not {words:?}.").into()) };
    let fs = FileSystem::parse(word).ok_or(format!("{word} names no file system this table has switches for."))?;
    for argument in command.iter().skip(1) {
        if argument.starts_with("/FS:") || argument == "/Y" { continue; }
        if !FormatOption::all().iter().any(|option| option_answers(*option, fs, argument)) { return Err(format!("{argument:?} is not a switch of the format table.")); }
    }
    Ok(())
}

/// Whether `argument` is this option's switch on this file system: that switch exactly where the option
/// answers on or off, and that switch with a value the option allows for it where it takes one. The off-state
/// switches (`/NoTrim`, `/NoRepairLogs`) are bare switches of their own; every switch that takes a value
/// carries its colon, so no value switch is ever read as the head of another one.
#[cfg(windows)]
fn option_answers(option: FormatOption, fs: FileSystem, argument: &str) -> bool {
    let Some(switch) = option.switches_for(fs).first() else { return false };
    if argument == *switch { return matches!(option.values(fs), Some(Values::Toggle | Values::InvertedToggle)); }
    let Some(rest) = argument.strip_prefix(switch) else { return false };
    match option.values(fs) {
        Some(Values::Sizes(list)) => rest.parse::<u32>().is_ok_and(|value| list.contains(&value)),
        Some(Values::Count(lo, hi)) => rest.parse::<u32>().is_ok_and(|value| value >= lo && value <= hi),
        Some(Values::States(words)) => words.contains(&rest),
        // A name the tool's own switch takes reached the command already, and a quote or a control character
        // in it was refused above.
        Some(Values::Label) => !rest.is_empty(),
        _ => false,
    }
}

/// The command of a format the machine's own storage engine will carry (README: the engine paragraph of
/// *Formatting a volume*). `/ENGINE` is no switch of any tool: it names which half of the privileged run
/// asks whom, and it is what the guard below reads the rest of the list against. Quick names nothing,
/// because quick is the engine's own default, and only a full initialization names itself — as `/FULL`,
/// the way the engine understands it, never as the tool's `/Q`. Only units this machine answered the
/// engine back with are taken, and a volume the tool's own band still carries is refused here: the engine
/// is never an alternative to the tool, only what that band cannot write.
#[cfg(windows)]
pub fn engine_format_arguments(volume: &Volume, fs: FileSystem, chosen: &[(FormatOption, Value)]) -> Result<Vec<String>, String> {
    let Some(target) = Target::of(volume) else { return Err("This volume has no drive letter to format.".into()) };
    if !fs.via_engine(target.size) { return Err(format!("the format tool's own band carries {} at {} bytes: the engine is asked only for what that band cannot write.", fs.word(), target.size)); }
    let unit = match chosen.iter().find(|(option, _)| *option == FormatOption::AllocationUnit).map(|(_, value)| value) {
        None => *fs.engine_allocation_units().first().ok_or_else(|| format!("the engine names no allocation unit for {}", fs.word()))?,
        Some(Value::Bytes(unit)) if fs.engine_allocation_units().contains(unit) => *unit,
        Some(Value::Bytes(unit)) => return Err(format!("this machine never answered the engine with a {unit}-byte unit for {}", fs.word())),
        Some(value) => return Err(format!("{value:?} is no allocation unit the engine is asked with.")),
    };
    let mut command = vec![format!("{}:", target.letter.to_ascii_uppercase()), "/ENGINE".into(), format!("/FS:{}", fs.word()), format!("/A:{unit}")];
    for (option, value) in chosen {
        match (option, value) {
            // The name rides with the act and the icon is the act's own second half: neither contributes a
            // switch, because the engine method names no parameter for either.
            (FormatOption::VolumeName | FormatOption::DeviceIcon | FormatOption::AllocationUnit, _) => {}
            (FormatOption::Quick, Value::Off) => command.push("/FULL".into()),
            (FormatOption::Quick, Value::On) => {}
            (FormatOption::Trim, Value::Off) => command.push("/NoTrim".into()),
            (FormatOption::Trim, Value::On) => {}
            _ => return Err(format!("the storage engine names no parameter for {}", option.label())),
        }
    }
    command.push("/Y".into());
    Ok(command)
}

/// The engine list with **every** name the page chose: the engine method takes no name parameter — the
/// closed set has no `FileSystemLabel` (README) — so a name never travels as a switch over there, and it
/// rides as [`NAME`] for the run to write after the format worked, exactly the way a name the tool's own
/// switch refuses does.
#[cfg(windows)]
fn carry_engine_name(arguments: Vec<String>, fs: FileSystem, chosen: &[(FormatOption, Value)]) -> Result<Vec<String>, String> {
    let Some(plan) = super::chosen_plan(fs, chosen)? else { return Ok(arguments) };
    if plan.label.is_empty() { return Ok(arguments); }
    let mut carried = arguments;
    carried.extend([NAME.into(), plan.label]);
    Ok(carried)
}

/// The engine list, checked by the privileged run against the **engine's** closed set: the marker exactly
/// once, FAT32 as the only file system word, exactly one allocation unit out of the units this machine
/// answered the engine back with, `/FULL` and `/NoTrim` as the only bare switches of their rows, and `/Y`
/// standing where every command of this feature leaves it. Like the tool guard this reads a list that
/// travelled through the machine's command line into a run holding the administrator's rights, and anything
/// else never reaches the engine.
#[cfg(windows)]
fn guard_engine_command(command: &[String]) -> Result<(), String> {
    if command.first().map(String::as_str).filter(|target| is_drive_letter(target)).is_none() {
        return Err(format!("The engine command must name the volume by its drive letter, and not {:?}.", command.first().map(String::as_str).unwrap_or_default()));
    }
    for argument in command.iter().skip(1) {
        if !argument.starts_with('/') || argument.contains('"') || argument.chars().any(char::is_control) { return Err(format!("{argument:?} is no switch of the engine's closed set.")); }
    }
    if command.iter().filter(|argument| **argument == "/ENGINE").count() != 1 { return Err("The engine command must name the engine exactly once.".into()); }
    let words: Vec<String> = command.iter().skip(1).filter(|argument| argument.starts_with("/FS:")).map(|argument| argument[4..].to_string()).collect();
    if words != ["FAT32".to_string()] { return Err(format!("The engine command carries FAT32 and no other file system, and not {words:?}.")); }
    if command.iter().filter(|argument| argument.starts_with("/A:")).count() != 1 { return Err("The engine command must name exactly one allocation unit.".into()); }
    if !command.iter().any(|argument| argument == "/Y") { return Err("The engine command must carry /Y, the way every command of this feature does.".into()); }
    for argument in command.iter().skip(1) {
        if argument == "/ENGINE" || argument == "/Y" || argument.starts_with("/FS:") || argument == "/FULL" || argument == "/NoTrim" { continue; }
        if argument.strip_prefix("/A:").is_some_and(|rest| rest.parse::<u32>().is_ok_and(|unit| FileSystem::Fat32.engine_allocation_units().contains(&unit))) { continue; }
        return Err(format!("{argument:?} is no switch of the engine's closed set."));
    }
    Ok(())
}

/// The format the storage engine writes, asked through `src\win\wmi_format.rs` with exactly the parameters
/// the guarded list names. What the engine answers — its words or its refusal — is the run's answer, in the
/// engine's own words (README: the engine paragraph of *Formatting a volume*).
#[cfg(windows)]
fn engine_run(command: &[String]) -> Result<String, String> {
    let letter = command[0].as_bytes()[0] as char;
    let unit = command.iter().find_map(|argument| argument.strip_prefix("/A:")).and_then(|rest| rest.parse::<u32>().ok()).ok_or("The engine command names no allocation unit this machine answered the engine with.".to_string())?;
    crate::win::wmi_format::format_volume(letter, "FAT32", unit, command.iter().any(|argument| argument == "/FULL"), !command.iter().any(|argument| argument == "/NoTrim"))
}

/// The list the privileged run was handed, with the encryption flag taken out of it, and whether it stood
/// there at all. The flag is no switch and never reaches a tool; a list naming it more than once is not a
/// list this run built, so it is refused rather than obeyed twice, and its absence is an answer of its own —
/// a format that was never asked for a mark marks nothing.
fn take_carried_mark(arguments: &[String]) -> Result<(Vec<String>, bool), String> {
    if arguments.iter().filter(|argument| **argument == ENCRYPT).count() > 1 { return Err(format!("{ENCRYPT} was named more than once.")); }
    Ok((arguments.iter().filter(|argument| **argument != ENCRYPT).cloned().collect(), arguments.iter().any(|argument| argument == ENCRYPT)))
}

/// The mark that encrypts the files added afterwards, asked of this machine's own encryption tool inside the
/// same privileged run, once the format answered success and once the name was written. Measured here on
/// 2026-11-23: this machine's recovery policy holds an invalid recovery certificate, the tool answered
/// status 1 with those words while a format beside it had already worked — so a refusal is told beside the
/// words of the format that did work, never in place of them, and no words here claim a mark the tool did
/// not answer. The tool's own words are the answer either way.
#[cfg(windows)]
fn mark_encrypted(words: String, letter: char) -> String {
    match act_tool("cipher", &encryption_arguments(letter)) {
        Ok(answer) => format!("{words}\n{answer}"),
        Err(why) => format!("{words}\nThe volume was formatted; its new files were not marked to be encrypted: {why}"),
    }
}

/// The name the run writes for itself, once the format answered success: this machine's own label call here,
/// the file system's own label program over there. A volume that was formatted and then refused its name is
/// told as the half-act it is, since the format itself did happen and the name is the smaller of the two.
#[cfg(windows)]
fn name_written_after(words: String, named: Option<&str>, write: impl FnOnce(&str) -> Result<String, String>) -> Result<String, String> {
    let Some(label) = named else { return Ok(words) };
    match write(label) {
        Ok(answer) => Ok(format!("{words}\n{answer}")),
        Err(why) => Ok(format!("{words}\nThe volume was formatted; its name was not written: {why}")),
    }
}

/// Whether the text is a bare drive letter with its colon and nothing else, as the format command names
/// its volume.
#[cfg(any(windows, test))]
fn is_drive_letter(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() == 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic()
}

/// A tool this act asks work of, started and waited for here — the format itself and the encryption mark
/// beside it. Not a reading client on purpose: the client stays alive when this instance is killed, so a
/// format is never cut in half by a window closing (docs\TOOL-STARTS.md).
#[cfg(windows)]
fn act_tool(program: &str, arguments: &[String]) -> Result<String, String> {
    let mut command = std::process::Command::new(program);
    command.args(arguments);
    // The rule every start of another program answers to: no console window of its own.
    crate::win::console::no_window(&mut command);
    match command.output() {
        Ok(out) => {
            let text = joined(&out.stdout, &out.stderr);
            if out.status.success() { return Ok(text); }
            Err(text)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(format!("{program} could not be started: it is not installed, or not on the path.")),
        Err(e) => Err(format!("{program} could not be started: {e}")),
    }
}

/// A tool whose whole answer is wanted, for the half over there: its answer is a read of words rather than
/// a write of a volume, so it goes through the funnel every reading client goes through.
#[cfg_attr(windows, allow(dead_code))]
fn run_tool_as_read(arguments: &[String]) -> Result<String, String> {
    let answer = crate::vcs::run::ask(&arguments[0], Path::new("."), &arguments[1..]);
    if answer.ok { return Ok(answer.text); }
    Err(answer.text)
}

/// The two streams of a client, in the order the windows show them.
#[cfg(windows)]
fn joined(out: &[u8], err: &[u8]) -> String {
    let mut text = String::from_utf8_lossy(out).to_string();
    if !text.is_empty() && !text.ends_with('\n') && !err.is_empty() { text.push('\n'); }
    text + &String::from_utf8_lossy(err)
}

/// The act as the administrator: this program's own file started again, its answer read back from the
/// file it was told to write, and that file left nowhere behind.
fn elevated(act: &str, arguments: &[String]) -> Result<String, String> {
    let outcome = outcome_path(act);
    let _ = std::fs::remove_file(&outcome);
    let started = start_elevated(&elevated_arguments(act, &outcome, arguments));
    let answer = std::fs::read_to_string(&outcome).ok();
    let _ = std::fs::remove_file(&outcome);
    answer_of(act, started, answer)
}

/// What a privileged run answered. A refused act ends that run with a code that is no success, and its
/// answer is the refusal in the tool's own words: the start's error only stands where no answer was written
/// at all — consent refused, or a run that never began.
fn answer_of(act: &str, started: Result<(), String>, answer: Option<String>) -> Result<String, String> {
    let Some(text) = answer else {
        started?;
        return Err(format!("The privileged run of {act} wrote no answer."));
    };
    let (ok, text) = read_outcome(&text);
    if ok { return Ok(text); }
    Err(text)
}

/// Starting the privileged run: the shell's `runas` verb on this program's own file, or the program
/// `FAILBRAUWSER_ELEVATE` names when a scenario answers for it.
#[cfg(windows)]
fn start_elevated(args: &[String]) -> Result<(), String> {
    if let Some(program) = seam(std::env::var_os(SEAM)) {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let mut command = std::process::Command::new(&program);
        command.arg(&exe).args(args).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
        // The rule every start of another program answers to: no console window of its own.
        crate::win::console::no_window(&mut command);
        let status = command.status().map_err(|e| format!("Cannot start {program}: {e}"))?;
        if !status.success() { return Err(format!("The stand-in run answered with code {}.", status.code().unwrap_or_default())); }
        return Ok(());
    }
    crate::win::elevate::run_self_with(args)
}

/// Starting the privileged run there: this program's own file again through `pkexec`, which is how Backup
/// Mode and the LVM volumes reach the administrator (`src\links\helper.rs`); recorded as never run here.
#[cfg(not(windows))]
fn start_elevated(args: &[String]) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let program = seam(std::env::var_os(SEAM)).unwrap_or_else(|| "pkexec".into());
    let mut argv: Vec<String> = vec![exe.to_string_lossy().to_string()];
    argv.extend(args.iter().cloned());
    let answer = crate::vcs::run::ask(&program, Path::new("."), &argv);
    if answer.ok { return Ok(()); }
    Err(answer.text)
}

/// The stand-in that answers for the privileged run, when the environment names one: it is started with
/// this program's own file name as its first argument, so it can hand the rest of the command straight
/// on. An empty answer names nothing, which is what leaving the variable unset means.
fn seam(value: Option<std::ffi::OsString>) -> Option<String> {
    value.filter(|value| !value.is_empty()).map(|value| value.to_string_lossy().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use FormatOption::*;
    use Value::*;

    #[test]
    fn a_refusal_the_privileged_run_wrote_is_answered_in_its_own_words_and_not_by_its_exit_code() {
        let refused = outcome_text(false, "mkfs.xfs: /dev/loop0 appears to contain an existing filesystem (ntfs).");
        assert_eq!(answer_of(FORMAT, Err(String::new()), Some(refused)), Err("mkfs.xfs: /dev/loop0 appears to contain an existing filesystem (ntfs).".into()));
        assert_eq!(answer_of(FORMAT, Ok(()), Some(outcome_text(true, "done"))), Ok("done".into()));
        // No answer at all: the start's own words, and where it has none, that nothing was answered.
        assert_eq!(answer_of(FORMAT, Err("Request dismissed".into()), None), Err("Request dismissed".into()));
        assert!(answer_of(FORMAT, Ok(()), None).unwrap_err().contains("wrote no answer"));
    }

    /// The privileged run writes its answer only as a new file: a link under that name is not followed.
    #[cfg(unix)]
    #[test]
    fn the_answer_is_never_written_through_a_link() {
        let here = tempfile::tempdir().expect("a folder of its own");
        let victim = here.path().join("victim");
        std::fs::write(&victim, b"keep me").expect("a file");
        let link = here.path().join("answer.out");
        std::os::unix::fs::symlink(&victim, &link).expect("a planted link");
        assert!(write_outcome(&link.to_string_lossy(), "ok\nwords").is_err());
        assert_eq!(std::fs::read(&victim).expect("the file"), b"keep me");
        assert!(outcome_path(FORMAT).starts_with(gtk::glib::user_runtime_dir()), "the answer lies in the user's own runtime folder");
    }

    /// Given a mounted volume, when the privileged run unmounted it and formatted it, then the words afterwards
    /// name no folder for the pin instead of staging a file in the folder the unmount took away (measured
    /// 2026-11-29 through pkexec on an SD card: "autorun.inf could not be staged" before, the sentence after).
    #[cfg(not(windows))]
    #[test]
    fn a_formatted_volume_names_no_folder_since_the_format_unmounted_it() {
        let gone = std::env::temp_dir().join("failbrauwser-no-such-mount-folder");
        let volume = Volume { device: "/dev/sdz1".into(), mount_points: vec![gone], ..Default::default() };
        let after = unmounted(&volume);
        assert!(after.mount_points.is_empty());
        assert_eq!(after.device, volume.device);
        let fits = format_words(&after, "FAT32", &[(FormatOption::VolumeName, Value::Text("ELEVATED".into()))], "mkfs.fat 4.2");
        assert_eq!(fits, "mkfs.fat 4.2");
        let pinned = format_words(&after, "FAT32", &[(FormatOption::VolumeName, Value::Text("Elevated".into()))], "mkfs.fat 4.2");
        assert!(pinned.contains("names no folder to write the pin into"), "{pinned}");
        assert!(!pinned.contains("could not be staged"), "{pinned}");
    }

    /// The privileged run is the administrator and the window is not: the answer file belongs to whoever owns
    /// the folder it lies in — the user's own runtime folder — and that owner may read it. A file left the
    /// administrator's, mode 0600, is unreadable to the window, which then tells a format that worked as a run
    /// that wrote no answer. Measured through pkexec on 2026-11-29: the window read the answer.
    #[cfg(unix)]
    #[test]
    fn the_answer_belongs_to_the_owner_of_the_folder_it_lies_in() {
        use std::os::unix::fs::MetadataExt;
        let here = tempfile::tempdir().expect("a folder of its own");
        let path = here.path().join("answer.out");
        write_outcome(&path.to_string_lossy(), "ok\nwords").expect("the answer");
        let (file, folder) = (std::fs::metadata(&path).expect("the file"), std::fs::metadata(here.path()).expect("the folder"));
        assert_eq!((file.uid(), file.gid()), (folder.uid(), folder.gid()));
        assert_eq!(file.mode() & 0o777, 0o600, "nobody but that owner reads it");
        assert_eq!(answer_owner(0, &folder), Some((folder.uid(), folder.gid())), "the administrator hands it over");
        assert_eq!(answer_owner(folder.uid() + 1, &folder), None, "anyone else keeps what is theirs, since only the administrator may hand a file over");
    }

    /// Every mkfs refuses a device that is mounted, so the privileged run takes every mount of it away first:
    /// the device itself, and for a whole disk each of its partitions — and nothing of a disk whose name only
    /// starts the same way.
    #[test]
    fn the_mounts_of_a_device_are_the_device_s_own_and_its_partitions() {
        let table = "/dev/nvme0n1p1 /boot vfat rw 0 0\n/dev/mmcblk0p1 /run/media/me/SD\\040CARD vfat rw 0 0\n/dev/mmcblk0 /mnt/whole ext4 rw 0 0\n/dev/mmcblk01 /mnt/other ext4 rw 0 0\n/dev/sdb1 /mnt/b ext4 rw 0 0\n/dev/sdb12 /mnt/b12 ext4 rw 0 0\n/dev/sdba1 /mnt/ba ext4 rw 0 0\ntmpfs /tmp tmpfs rw 0 0\n";
        let same = |source: &str| source.to_string();
        assert_eq!(mounts_of("/dev/mmcblk0p1", table, same), vec![PathBuf::from("/run/media/me/SD CARD")], "the escaped space is a space");
        assert_eq!(mounts_of("/dev/mmcblk0", table, same), vec![PathBuf::from("/run/media/me/SD CARD"), PathBuf::from("/mnt/whole")]);
        assert_eq!(mounts_of("/dev/sdb", table, same), vec![PathBuf::from("/mnt/b"), PathBuf::from("/mnt/b12")]);
        assert_eq!(mounts_of("/dev/sdb1", table, same), vec![PathBuf::from("/mnt/b")]);
        assert!(mounts_of("/dev/sdc", table, same).is_empty());
        // A source named through a link is the device the link names.
        let linked = "/dev/disk/by-label/SD /run/media/me/SD vfat rw 0 0\n";
        assert_eq!(mounts_of("/dev/mmcblk0p1", linked, |source| if source == "/dev/disk/by-label/SD" { "/dev/mmcblk0p1".into() } else { source.into() }), vec![PathBuf::from("/run/media/me/SD")]);
    }

    #[test]
    fn an_answer_round_trips_both_verdicts_and_their_words() {
        let written = outcome_text(true, "The volume was formatted.\nEverything on it is gone.");
        let (ok, text) = read_outcome(&written);
        assert!(ok);
        assert_eq!(text, "The volume was formatted.\nEverything on it is gone.");
        let (ok, text) = read_outcome(&outcome_text(false, "Access is denied."));
        assert!(!ok);
        assert_eq!(text, "Access is denied.");
        // A file holding nothing but a verdict answers with no words, and a file that is no answer at all
        // is a refusal rather than a silent success.
        assert_eq!(read_outcome("ok"), (true, String::new()));
        assert_eq!(read_outcome(""), (false, String::new()));
    }

    #[test]
    fn the_answer_file_names_the_act_and_this_instance() {
        let rename = outcome_path(RENAME);
        let format = outcome_path(FORMAT);
        assert_ne!(rename, format, "two acts of one instance must not answer into one file");
        assert!(rename.to_string_lossy().contains(&std::process::id().to_string()), "the file names this instance: {}", rename.display());
        assert_eq!(rename.extension().map(|e| e.to_string_lossy().to_string()), Some("out".into()));
    }

    #[test]
    fn the_arguments_name_the_act_then_the_answer_file_then_the_act_s_own() {
        let args = elevated_arguments(FORMAT, Path::new("/tmp/fb.out"), &["E:".into(), "/FS:NTFS".into(), "/Y".into()]);
        assert_eq!(args, [FORMAT, OUTCOME, "/tmp/fb.out", "E:", "/FS:NTFS", "/Y"]);
        let (outcome, rest) = split_arguments(&args);
        assert_eq!(outcome.as_deref(), Some("/tmp/fb.out"));
        assert_eq!(rest, [FORMAT, "E:", "/FS:NTFS", "/Y"]);
        // An act started without the flag is still the act; the absence is not a crash.
        let (outcome, rest) = split_arguments(&[RENAME.into(), "E:".into()]);
        assert_eq!(outcome, None);
        assert_eq!(rest, [RENAME, "E:"]);
    }

    /// The privileged half answers every act it can be started with, and answers a refusal the same way:
    /// a file that says no, so the window never has to guess what a missing answer meant. No act here
    /// reaches a tool or a volume: each one is refused by the guard that runs before either exists.
    #[test]
    fn the_privileged_half_answers_for_the_act_it_was_started_with() {
        let outcome = outcome_path("test");
        let _ = std::fs::remove_file(&outcome);
        assert_eq!(execute(&[RENAME.into(), OUTCOME.into(), outcome.display().to_string()]), 1, "a name without a volume is refused with a reason");
        assert_eq!(read_outcome(&std::fs::read_to_string(&outcome).expect("the answer file is written even for a refusal")), (false, "A volume and its new name are needed.".to_string()));
        assert_eq!(execute(&[FORMAT.into(), OUTCOME.into(), outcome.display().to_string(), "/FS:NTFS".into(), "/Y".into()]), 1, "a command that names no volume is refused before the tool exists");
        assert!(!read_outcome(&std::fs::read_to_string(&outcome).expect("the answer file is written even for a refusal")).0);
        assert_eq!(execute(&["--elsewhere".into()]), 1, "an argument that names no act is answered, not ignored");
        let _ = std::fs::remove_file(&outcome);
    }

    /// The command that reaches the format tool is the closed table again: no volume letter, or an
    /// argument that is no switch, and the tool is never started at all.
    #[test]
    fn only_a_command_of_the_table_reaches_the_format_tool() {
        for not in ["", "F:\\", "FF:", "1:", "/F:", "F: extra"] {
            let why = run_format(&[not.into(), "/FS:NTFS".into(), "/Y".into()]).unwrap_err();
            assert!(why.contains("drive letter") || why.contains("is not a format program"), "{not:?}: {why}");
        }
        #[cfg(windows)]
        assert!(run_format(&["F:".into(), "/V:a \"b".into()]).unwrap_err().contains("not a switch of the format table"), "a quote cannot travel into the parameter string");
        // What does reach the tool is never run here: the authorized verification step of docs\WINDOWS.md
        // is the only place a format of this feature is measured, on the stick it names. Over there the named
        // program is no longer the refusal — its own usage is the switch list, and a switch that list does
        // not name is refused before the tool exists, whether or not this machine happens to hold the tool.
        // A machine without that tool refuses it before its usage is asked; either way nothing runs.
        #[cfg(not(windows))]
        {
            let why = run_format(&["mkfs.exfat".into(), "-fb-not-a-real-switch".into(), "/dev/fake-photos".into()]).unwrap_err();
            assert!(why.contains("is not a switch") || why.contains("is not a format program this machine has"), "a switch the tool's usage does not name is refused, not run: {why}");
        }
        // The mark travels as a flag of the act and is taken out before the tool exists; that it never
        // reaches a command is the other test's claim. What this one holds is the guard's own rule: an
        // argument that is no switch at all is refused before the tool is started.
    }

    /// The privileged run's guard names the **table**, not merely the shape of a switch: this list reaches a
    /// run that holds the administrator's rights by travelling through the machine's command line, so a switch
    /// the table never named, a value outside the values that option names for that file system, and a file
    /// system word the table has none of are each refused before a tool exists. The command the table builds
    /// itself passes, switches and all.
    #[test]
    #[cfg(windows)]
    fn the_privileged_guard_names_the_table_and_not_merely_the_shape_of_a_switch() {
        let good = format_argv(Target { letter: 'f', size: 64_160_400_896 }, FileSystem::Ntfs, &[(VolumeName, Text("Samsung-64-GB".into())), (AllocationUnit, Bytes(4096)), (Quick, On), (Compression, On), (Encryption, On), (BiggerFileRecords, State("enable")), (LogSize, Count(4096)), (ShortNames, State("disable")), (RepairLogs, Off), (Trim, Off), (DirectAccess, State("disable")), (TransactionalNames, State("disable"))]).unwrap();
        assert!(guard_command(&good).is_ok(), "{good:?}");
        for foreign in ["/NOTASWITCH", "/A:9999", "/S:maybe", "/P:7", "/FS:BOGUS", "/C:", "/SHA256Checksums", "-C"] {
            let mut command = vec!["F:".to_string(), "/FS:NTFS".to_string(), "/Y".to_string()];
            command.push(foreign.into());
            assert!(guard_command(&command).is_err(), "{foreign:?} passed the guard of an elevated run");
        }
        // The name and the mark of the act are no switches, and they are taken out of the list before this
        // guard runs — so a list still holding either is not a command at all.
        assert!(guard_command(&["F:".into(), "/FS:NTFS".into(), "/Y".into(), ENCRYPT.into()]).is_err(), "a flag of the act is no switch");
    }

    /// The mark the format tool cannot make travels to the privileged run as one flag of its own, the way a
    /// name that tool's switch refuses does, so the command that tool is started with stays switches alone.
    /// And the step it becomes is the machine's own tool, on the root **with its trailing backslash** —
    /// measured 2026-11-23, where the same path without it was read as a name inside the folder above.
    #[test]
    fn the_encryption_mark_travels_as_one_flag_of_the_act() {
        let target = Target { letter: 'f', size: 64_160_400_896 };
        let marked = [(VolumeName, Text("Samsung-64-GB".into())), (Encryption, On)];
        assert_eq!(carry_mark(format_argv(target, FileSystem::Ntfs, &marked).unwrap(), &marked).unwrap(), vec!["F:", "/FS:NTFS", "/V:Samsung-64-GB", "/Y", ENCRYPT]);
        let unmarked = [(VolumeName, Text("Samsung-64-GB".into())), (Encryption, Off)];
        assert_eq!(carry_mark(format_argv(target, FileSystem::Ntfs, &unmarked).unwrap(), &unmarked).unwrap(), vec!["F:", "/FS:NTFS", "/V:Samsung-64-GB", "/Y"], "a mark nobody asked for is never carried");
        assert_eq!(encryption_arguments('f'), ["/E".to_string(), "F:\\".to_string()], "the machine's own tool, named on the root itself");
    }

    /// The privileged run takes that flag out of the list before the tool exists and hands back whether the
    /// mark was asked for; the flag twice is refused, and its absence is an answer rather than a guess.
    #[test]
    fn the_privileged_run_takes_the_mark_out_of_the_command() {
        let (command, marked) = take_carried_mark(&["F:".into(), "/FS:NTFS".into(), "/Y".into(), ENCRYPT.into()]).unwrap();
        assert_eq!(command, ["F:", "/FS:NTFS", "/Y"]);
        assert!(marked);
        let (command, marked) = take_carried_mark(&["F:".into(), "/Y".into()]).unwrap();
        assert_eq!((command, marked), (vec!["F:".to_string(), "/Y".to_string()], false), "no flag is a no-mark, not a failure");
        assert!(take_carried_mark(&[ENCRYPT.into(), "F:".into(), ENCRYPT.into()]).is_err(), "the flag once at most");
    }

    /// A name the tool's own switch refuses (measured: any name holding a space) travels to the privileged
    /// run as the act's own argument, so the command the tool is started with keeps to switches.
    #[test]
    fn a_name_the_tool_refuses_travels_as_the_runs_own_argument() {
        let target = Target { letter: 'f', size: 64_160_400_896 };
        let spaced = [(VolumeName, Text("Samsung 64 GB".into())), (AllocationUnit, Bytes(2048)), (Quick, On)];
        assert_eq!(carry_name(format_argv(target, FileSystem::Ntfs, &spaced).unwrap(), FileSystem::Ntfs, &spaced).unwrap(), vec!["F:", "/FS:NTFS", "/A:2048", "/Q", "/Y", NAME, "Samsung 64 GB"]);
        let plain = [(VolumeName, Text("Samsung-64-GB".into()))];
        assert_eq!(carry_name(format_argv(target, FileSystem::Ntfs, &plain).unwrap(), FileSystem::Ntfs, &plain).unwrap(), vec!["F:", "/FS:NTFS", "/V:Samsung-64-GB", "/Y"], "a name the switch takes is never carried as well");
    }

    /// The privileged run takes that name out of the list before the tool is started and hands it back by
    /// itself: the list it runs is only ever the table's switches, and a name that cannot travel as an
    /// argument — nothing there, a switch, another flag, a control character, the flag twice — is refused.
    #[test]
    fn the_privileged_run_splits_the_carried_name_from_the_command() {
        let (command, named) = take_carried_name(&["F:".into(), "/FS:NTFS".into(), "/Q".into(), NAME.into(), "Samsung 64 GB".into()]).unwrap();
        assert_eq!(command, vec!["F:", "/FS:NTFS", "/Q"], "the list the tool is started with holds switches only");
        assert_eq!(named.as_deref(), Some("Samsung 64 GB"));
        let (alone, none) = take_carried_name(&["F:".into(), "/Y".into()]).unwrap();
        assert_eq!(alone, vec!["F:", "/Y"]);
        assert_eq!(none.as_deref(), None, "a command of switches alone carries nothing");
        for bad in [vec!["F:".into(), NAME.into()], vec!["F:".into(), NAME.into(), "/FS:NTFS".into()], vec!["F:".into(), NAME.into(), "-x".into()], vec!["F:".into(), NAME.into(), "a\u{7}b".into()], vec!["F:".into(), NAME.into(), "one".into(), NAME.into(), "two".into()]] {
            assert!(take_carried_name(&bad).is_err(), "{bad:?} is no name to carry");
        }
    }

    #[test]
    fn the_command_shape_the_table_builds_passes_the_privileged_guard() {
        let argv = format_argv(Target { letter: 'f', size: 64_160_400_896 }, FileSystem::Ntfs, &[(VolumeName, Text("Samsung 64 GB".into())), (AllocationUnit, Bytes(8192)), (Quick, On)]).unwrap();
        assert!(is_drive_letter(&argv[0]) && argv[1..].iter().all(|switch| switch.starts_with('/') && !switch.contains('"') && !switch.chars().any(char::is_control)), "{argv:?}");
    }

    #[test]
    fn the_tools_over_there_are_named_for_the_file_systems_that_have_them() {
        assert_eq!(label_arguments(FileSystem::Ntfs, "/dev/sda1", "Data").unwrap(), ["ntfslabel", "/dev/sda1", "Data"]);
        assert_eq!(label_arguments(FileSystem::ExFat, "/dev/sdb1", "Stick").unwrap(), ["exfatlabel", "/dev/sdb1", "Stick"]);
        assert_eq!(label_arguments(FileSystem::Fat32, "/dev/sdc1", "CARD").unwrap(), ["mlabel", "-i/dev/sdc1", "::CARD"]);
        assert_eq!(label_arguments(FileSystem::ReFs, "/dev/sdd1", "X"), None, "no tool is named there for a file system that has none");
        // A device this machine does not have is refused in the same words on every machine, before the tools
        // over there are asked whether they stand at all.
        let choice = ToolChoice { program: "mkfs.exfat".into(), ..Default::default() };
        let absent = tool_format_arguments(&Volume { device: "/dev/no-such-fake-photos".into(), fs_type: "exFAT".into(), ..Default::default() }, &choice).unwrap_err();
        assert_eq!(absent, "/dev/no-such-fake-photos is no device this machine has to format");
        assert!(tool_format_arguments(&Volume { fs_type: "exFAT".into(), ..Default::default() }, &choice).is_err(), "a volume with no device name has nothing to format");
    }

    /// The command over there names the chosen switches of the tool's own usage, the name through the
    /// tool's own label switch — shortened to what a file system this program knows can hold — and the
    /// device last; a switch the usage never named is refused, and so is a name for a tool with no label.
    #[test]
    fn the_command_over_there_is_the_tool_its_named_switches_its_label_and_the_device() {
        let rows = crate::fsformat::mkfs::parse("Usage: mkfs.fat [OPTIONS] TARGET\n  -F SIZE   Select FAT size SIZE (12, 16 or 32)\n  -c        Check for bad blocks\n  -n LABEL  Set volume name to LABEL (up to 11 characters long)\n");
        let fat = crate::fsformat::mkfs::Tool { kind: "vfat".into(), program: "mkfs.vfat".into(), path: PathBuf::from("/usr/bin/mkfs.vfat") };
        let stick = Volume { device: "/dev/sdb1".into(), fs_type: "vfat".into(), ..Default::default() };
        let choice = ToolChoice { program: "mkfs.vfat".into(), picks: vec![("-F".into(), Some("32".into())), ("-c".into(), None)], name: "Family Pictures 2026".into(), icon: None };
        let command = command_of(&fat, &rows, &stick, &choice).unwrap();
        assert_eq!(command[..5], ["mkfs.vfat", "-F", "32", "-c", "-n"], "{command:?}");
        assert_eq!(command.last().map(String::as_str), Some("/dev/sdb1"));
        assert!(command[5].len() <= 11, "FAT32 holds eleven characters of the name: {command:?}");
        let other = ToolChoice { picks: vec![("-Z".into(), None)], ..choice.clone() };
        assert!(command_of(&fat, &rows, &stick, &other).unwrap_err().contains("-Z"), "a switch the usage never named");
        let unlabelled = crate::fsformat::mkfs::parse("Usage: mkfs.minix [options] device\n  -c  check the device for bad blocks\n");
        let minix = crate::fsformat::mkfs::Tool { kind: "minix".into(), program: "mkfs.minix".into(), path: PathBuf::from("/usr/bin/mkfs.minix") };
        let named = ToolChoice { program: "mkfs.minix".into(), name: "Data".into(), ..Default::default() };
        assert!(command_of(&minix, &unlabelled, &stick, &named).unwrap_err().contains("no switch for a volume label"));
        let plain = ToolChoice { program: "mkfs.minix".into(), ..Default::default() };
        assert_eq!(command_of(&minix, &unlabelled, &stick, &plain).unwrap(), ["mkfs.minix", "/dev/sdb1"], "no name, no label switch needed");
    }

    /// The act is refused before a command exists wherever the gate refuses the volume, and a name the
    /// file system cannot hold is refused without anything being written.
    #[test]
    fn no_act_exists_for_a_volume_the_gate_refuses() {
        let optical = Volume { device: "q:".into(), fs_type: "exFAT".into(), optical: true, drive_size: 64_160_400_896, size: 64_160_400_896, ..Default::default() };
        assert!(rename(&optical, "Name").unwrap_err().contains("optical"));
        #[cfg(windows)]
        assert!(format(&optical, FileSystem::ExFat, &[]).unwrap_err().contains("optical"));
        #[cfg(not(windows))]
        assert!(format_with(&optical, &ToolChoice::default()).unwrap_err().contains("optical"));
        let tiny = Volume { device: "q:".into(), fs_type: "exFAT".into(), drive_size: 1_000, ..Default::default() };
        assert!(rename(&tiny, "Name").unwrap_err().contains("size"));
        let unnamed = Volume { device: "q:".into(), fs_type: "ext4".into(), drive_size: 64_160_400_896, size: 64_160_400_896, ..Default::default() };
        assert!(rename(&unnamed, "Name").unwrap_err().contains("ext4"), "the machine answers a file system no label rule of ours names");
        // A name the file system cannot carry at all is refused here, so the write is never attempted and
        // a bad name cannot reach a volume through the privileged run either.
        let bad = Volume { device: "q:".into(), fs_type: "NTFS".into(), drive_size: 64_160_400_896, size: 64_160_400_896, ..Default::default() };
        assert!(rename(&bad, "a/b").unwrap_err().contains('/'));
    }

    /// The binding of the label write, without writing a volume: a letter the machine names no drive for
    /// answers with its own refusal, which is the words the act's message is built from.
    #[test]
    #[cfg(windows)]
    fn the_label_write_carries_the_machine_s_own_refusal() {
        assert_eq!(crate::win::storage::drive_mask() & (1 << ('z' as u32 - 'a' as u32)), 0, "Z: is expected to be no drive on this machine");
        let code = crate::win::storage::set_label("Z:\\", "Nothing").unwrap_err();
        assert_ne!(code, 5, "a drive that is not there is a refusal of the name's target, not of the rights");
        assert_ne!(code, 0, "a refusal answers with the machine's code");
    }

    #[test]
    fn the_stand_in_that_answers_for_the_privileged_run_is_named_by_the_environment() {
        assert_eq!(seam(None), None, "no stand-in unless the environment names one");
        assert_eq!(seam(Some(std::ffi::OsString::new())), None, "an empty answer names nothing");
        assert_eq!(seam(Some(std::ffi::OsString::from("fb-elevate-shim.exe"))).as_deref(), Some("fb-elevate-shim.exe"));
    }

    #[test]
    fn the_drive_letter_of_a_volume_and_a_bare_letter_are_told_apart() {
        assert_eq!(crate::fsformat::drive_letter("F:\\"), Some('f'));
        assert!(!is_drive_letter("F:\\"), "the format command names its volume by the letter alone");
        assert!(is_drive_letter("f:"));
        assert!(!is_drive_letter("/dev/sdb1"));
    }

    /// Both icon verbs write files into a folder. A volume naming no mount point and no drive letter names
    /// nothing to write into, so the act refuses it before one byte exists (README: *Device icons*).
    #[test]
    fn a_volume_naming_no_folder_is_refused_both_icon_acts() {
        let v = Volume { device: "/dev/fake-Photos".into(), fs_type: "NTFS".into(), ..Default::default() };
        for (act, answer) in [("create", create_icon(&v, "NTFS", Shape::UsbStick, "Photos")), ("remove", remove_icon(&v))] {
            let why = answer.err().unwrap_or_else(|| panic!("the {act} icon act wrote into a folder that does not exist"));
            assert!(why.contains("no folder"), "the {act} act refused a nameless volume with other words: {why}");
        }
    }

    /// A read-only volume gets no device icon: the verbs write files, and this volume refuses writes.
    #[test]
    fn a_read_only_volume_is_refused_both_icon_acts() {
        let v = Volume { device: "/dev/fake-Photos".into(), mount_points: vec![PathBuf::from("/media/photos")], read_only: true, ..Default::default() };
        for act in ["create", "remove"] {
            let why = if act == "create" { create_icon(&v, "NTFS", Shape::SdCard, "Photos") } else { remove_icon(&v) }.err().unwrap_or_else(|| panic!("the {act} icon act wrote onto a read-only volume"));
            assert!(why.contains("read-only"), "the {act} act refused a read-only volume with other words: {why}");
        }
    }

    /// What the privileged run is handed: the folder, the shape by the name its picture carries, the words
    /// the machine reported, the size, the name to pin and the file system that bounds it — everything the
    /// child needs to draw the same picture without asking the window again.
    #[test]
    fn the_icon_arguments_name_the_folder_the_shape_and_the_words() {
        let v = Volume { device: "/dev/fake-stick".into(), mount_points: vec![PathBuf::from("/media/stick")], fs_type: "FAT32".into(), drive_name: "SanDisk Ultra".into(), drive_size: 64_160_400_896, size: 64_143_622_144, ..Default::default() };
        assert_eq!(icon_arguments(&v, "FAT32", Shape::MicroSd, "Samsung 64 GB"), ["/media/stick", "msd", "SanDisk Ultra", "64160400896", "Samsung 64 GB", "FAT32"], "the drive size is the size the picture prints, not the partition's");
        assert_eq!(unicon_arguments(&v), ["/media/stick"]);
    }

    /// A volume this machine names by letter but has not mounted — which is exactly what a volume is right
    /// after it was formatted, before its record is read again — still names the folder its four files go
    /// into: the root of that letter.
    #[test]
    #[cfg(windows)]
    fn a_volume_this_machine_names_by_letter_names_the_root_of_that_letter() {
        let v = Volume { device: "F:".into(), ..Default::default() };
        assert_eq!(root_of(&v).map(|p| p.display().to_string()), Some("F:\\".into()));
    }

    /// The privileged half writes what it was asked for: the four files stand in the folder it was given,
    /// and the outcome file says so. This is the child side of the act without any rights being asked for.
    #[test]
    fn the_privileged_icon_run_writes_the_four_files_into_the_folder_it_was_given() {
        let here = tempfile::tempdir().expect("a folder of its own");
        let (root, outcome) = (here.path().to_path_buf(), outcome_path(ICON));
        let code = execute(&[ICON.into(), OUTCOME.into(), outcome.display().to_string(), root.display().to_string(), "usbstick".into(), "SanDisk Ultra".into(), "64160400896".into(), "Samsung 64 GB".into(), "FAT32".into()]);
        assert_eq!(code, 0, "the privileged icon run refused a folder it was given");
        let (ok, text) = read_outcome(&std::fs::read_to_string(&outcome).expect("the answer of the privileged icon run"));
        assert!(ok, "the privileged icon run answered no: {text}");
        for name in [icon::DEVICE_IMAGE, icon::FOLDER_ICON, icon::AUTORUN, icon::DESKTOP] {
            assert!(root.join(name).is_file(), "{name} was not written by the privileged icon run");
        }
        let autorun = icon::decode(&std::fs::read(root.join(icon::AUTORUN)).expect("the file the run wrote"));
        assert!(icon::marked(&autorun), "the file the privileged run wrote does not carry the marker of ours");
        assert!(autorun.contains("ModelName=USB stick 64 GB"), "the run drew the wrong shape or the wrong size: {autorun}");
        assert!(autorun.contains("label=SAMSUNG 64"), "the privileged run did not settle the name by the file system's own rule: {autorun}");
        crate::osprim::set_attr_bits(&root, 0, crate::osprim::SYSTEM | crate::osprim::HIDDEN);
        let _ = std::fs::remove_file(&outcome);
    }

    /// The privileged removal reads the marker and nothing else: a text file of somebody else keeps every
    /// byte it had, and the words of the refusal name what was kept.
    #[test]
    fn the_privileged_removal_takes_only_a_file_the_marker_names() {
        let here = tempfile::tempdir().expect("a folder of its own");
        let (root, outcome) = (here.path().to_path_buf(), outcome_path(UNICON));
        std::fs::write(root.join(icon::AUTORUN), "[autorun]\r\nicon=theirs.ico,0\r\n").expect("an autorun.inf of somebody else");
        std::fs::write(root.join(icon::DESKTOP), "[.ShellClassInfo]\r\nIconResource=theirs.ico,0\r\n").expect("a desktop.ini of somebody else");
        let code = execute(&[UNICON.into(), OUTCOME.into(), outcome.display().to_string(), root.display().to_string()]);
        assert_eq!(code, 0, "the privileged removal refused a folder holding nothing of ours");
        let (ok, text) = read_outcome(&std::fs::read_to_string(&outcome).expect("the answer of the privileged removal"));
        assert!(ok, "the privileged removal answered no: {text}");
        for name in [icon::AUTORUN, icon::DESKTOP] {
            assert!(root.join(name).is_file(), "{name} of somebody else was taken away");
        }
        assert!(text.contains("kept"), "the answer does not say what was kept: {text}");
        let _ = std::fs::remove_file(&outcome);
    }

    /// Every flag `execute` answers has to be one the program's own file recognizes when it is started with
    /// it: a flag that reaches the privileged half but is named to no branch of the start opens the program's
    /// windows instead of doing the act, and the waiting window reads back an answer file that never comes.
    #[test]
    fn the_start_routes_every_act_the_privileged_half_answers() {
        for flag in [RENAME, FORMAT, ICON, UNICON] {
            assert!(is_act(Some(flag)), "{flag} is answered as an act but named to no branch of the start");
        }
        assert!(!is_act(Some("--elsewhere")), "an argument that names no act must not be taken as one");
        assert!(!is_act(None), "a start naming no argument at all is not an act");
    }

    /// The device-icon box of the format page is a second act on the volume the format tool has just written,
    /// so its words join the tool's own answer instead of replacing them: an unticked box answers with the
    /// tool's words exactly as they were, a ticked one names the icon that stands and the files that carry it,
    /// and an icon that could not be written is told beside a format that did work (README: *Device icons*).
    #[test]
    fn the_icon_of_a_format_joins_the_words_of_the_tool_it_follows() {
        let here = tempfile::tempdir().expect("a folder of its own");
        let root = here.path().to_path_buf();
        let v = Volume { device: "E:".into(), mount_points: vec![root.clone()], fs_type: "FAT32".into(), drive_name: "SanDisk Ultra".into(), drive_size: 64_160_400_896, ..Default::default() };
        let tool = "The volume was formatted.\nEverything on it is gone.";
        let named = [(VolumeName, Text("Samsung 64 GB".into()))];
        let unticked = format_words(&v, "FAT32", &named, tool);
        assert!(unticked.starts_with(tool), "the tool's own words are no longer the head of an unticked format: {unticked}");
        assert!(unticked.contains("pinned"), "the unticked box leaves the name it was given unpinned: {unticked}");
        assert!(!root.join(icon::DEVICE_IMAGE).exists(), "an unticked box wrote a picture anyway");
        let mut ticked = named.to_vec();
        ticked.push((DeviceIcon, Text("usbstick".into())));
        let answer = format_words(&v, "FAT32", &ticked, tool);
        assert!(answer.starts_with(tool), "the words of the format tool are no longer the head of the answer: {answer}");
        assert!(answer.contains("The device icon stands on"), "the answer does not name the icon that stands: {answer}");
        assert!(root.join(icon::DEVICE_IMAGE).is_file(), "a ticked box wrote no picture of its own");
        crate::osprim::set_attr_bits(&root, 0, crate::osprim::SYSTEM | crate::osprim::HIDDEN);
        // A volume that names no folder is refused by the icon act, and that refusal cannot undo the format.
        let nameless = Volume { device: "/dev/fake-Photos".into(), ..Default::default() };
        let answer = format_words(&nameless, "NTFS", &ticked, tool);
        assert!(answer.starts_with(tool) && answer.contains("was not written"), "a format that worked is hidden by an icon that failed: {answer}");
    }

    /// The pair of text files a name needs is the naming act's own work: a volume naming a folder gets them,
    /// a volume naming none is told as such instead of being left quietly unpinned, and a name the file system
    /// holds writes nothing of its own (README: *Renaming a volume*).
    #[test]
    fn the_pin_of_a_name_is_written_where_a_folder_stands_and_told_where_none_does() {
        let here = tempfile::tempdir().expect("a folder of its own");
        let v = Volume { device: "E:".into(), mount_points: vec![here.path().to_path_buf()], fs_type: "FAT32".into(), drive_name: "Samsung Flash Drive".into(), ..Default::default() };
        let plan = name_plan(FileSystem::Fat32, "Samsung 64 GB").expect("a name FAT32 is given");
        let words = name_pins_at(&v, &plan);
        assert!(words.contains("pinned"), "the act does not say the name stands pinned: {words}");
        for name in [icon::AUTORUN, icon::DESKTOP] {
            assert!(here.path().join(name).is_file(), "{name} of the pin did not stand");
        }
        assert!(!here.path().join(icon::DEVICE_IMAGE).is_file(), "a naming act drew a picture of its own");

        // The same volume named to nothing: the pair goes with the name it carried, and the root's mark comes
        // back off with it (README: *Renaming a volume*).
        let cleared = name_plan(FileSystem::Fat32, "").expect("an empty name settles to a plan of nothing");
        let words = name_pins_at(&v, &cleared);
        assert!(words.contains("taken back"), "the pair of a name that went away stands on: {words}");
        for name in [icon::AUTORUN, icon::DESKTOP] {
            assert!(!here.path().join(name).is_file(), "{name} outlived the name it pinned");
        }
        crate::osprim::set_attr_bits(here.path(), 0, crate::osprim::SYSTEM | crate::osprim::HIDDEN);

        let nameless = Volume { device: "/dev/fake-Photos".into(), fs_type: "FAT32".into(), ..Default::default() };
        let words = name_pins_at(&nameless, &plan);
        assert!(words.contains("no folder"), "a volume naming no folder is left quietly unpinned: {words}");

        let there = tempfile::tempdir().expect("a folder of its own");
        let holds = Volume { device: "E:".into(), mount_points: vec![there.path().to_path_buf()], fs_type: "NTFS".into(), drive_name: "Samsung Flash Drive".into(), ..Default::default() };
        let plan = name_plan(FileSystem::Ntfs, "Samsung 64 GB").expect("a name NTFS holds outright");
        assert!(name_pins_at(&holds, &plan).is_empty(), "a name NTFS holds wrote words of its own: {}", name_pins_at(&holds, &plan));
        for name in [icon::AUTORUN, icon::DESKTOP, icon::DEVICE_IMAGE, icon::FOLDER_ICON] {
            assert!(!there.path().join(name).exists(), "{name} stands where the name needed no pin at all");
        }
    }

    /// A format whose device-icon box stayed unticked still carries the name it was given, because the label
    /// the tool wrote is the short variant of it (README: *Formatting a volume*, *Renaming a volume*).
    #[test]
    fn a_format_with_an_unticked_box_still_pins_the_name_it_was_given() {
        let here = tempfile::tempdir().expect("a folder of its own");
        let root = here.path().to_path_buf();
        let v = Volume { device: "E:".into(), mount_points: vec![root.clone()], fs_type: "FAT32".into(), drive_name: "SanDisk Ultra".into(), drive_size: 64_160_400_896, ..Default::default() };
        let tool = "The volume was formatted.\nEverything on it is gone.";
        let answer = format_words(&v, "FAT32", &[(VolumeName, Text("Samsung 64 GB".into()))], tool);
        assert!(answer.starts_with(tool), "the tool's own words are no longer the head of the answer: {answer}");
        assert!(answer.contains("pinned"), "the name the tool cannot carry is left unpinned: {answer}");
        for name in [icon::AUTORUN, icon::DESKTOP] {
            assert!(root.join(name).is_file(), "{name} of the pin did not stand after the format");
        }
        assert!(!root.join(icon::DEVICE_IMAGE).is_file(), "an unticked box drew a picture anyway");
        crate::osprim::set_attr_bits(&root, 0, crate::osprim::SYSTEM | crate::osprim::HIDDEN);
    }

    /// The privileged rename is handed the folder, the name as it was typed and the model, so the one run that
    /// takes the label writes the pin too and naming a volume answers one consent dialog (README: *Renaming a
    /// volume*).
    #[test]
    fn the_privileged_rename_carries_what_the_pin_of_the_name_needs() {
        let v = Volume { device: "F:\\".into(), fs_type: "exFAT".into(), drive_name: "Samsung Flash Drive".into(), drive_size: 64_157_253_632, ..Default::default() };
        // A drive letter is a folder only where Windows answers it (`root_of`); elsewhere it names none.
        let folder = if cfg!(windows) { "F:\\" } else { "" };
        assert_eq!(admin_rename_arguments(&v, FileSystem::ExFat, "Samsung 64 GB", "Samsung 64"), ["F:\\", "Samsung 64", "exFAT", folder, "Samsung 64 GB", "Samsung Flash Drive"]);
        let nameless = Volume { device: "/dev/fake-Photos".into(), fs_type: "FAT32".into(), ..Default::default() };
        assert_eq!(admin_rename_arguments(&nameless, FileSystem::Fat32, "Samsung 64 GB", "SAMSUNG 64"), ["/dev/fake-Photos", "SAMSUNG 64", "FAT32", "", "Samsung 64 GB", ""], "a volume naming no folder says so with an empty folder");
    }

    /// A privileged rename run whose target the machine refuses answers the refusal into the outcome file, and
    /// writes no pin it was not allowed to name a volume for.
    #[test]
    #[cfg(windows)]
    fn the_privileged_rename_refuses_a_target_the_machine_does_not_answer() {
        let (here, outcome) = (tempfile::tempdir().expect("a folder of its own"), outcome_path(RENAME));
        let root = here.path().join("nothing");
        let code = execute(&[RENAME.into(), OUTCOME.into(), outcome.display().to_string(), "Q:\\".into(), "Label".into(), "NTFS".into(), root.display().to_string(), "Label".into(), "Samsung Flash Drive".into()]);
        assert_eq!(code, 1, "a privileged rename of a letter this machine has no answered as success");
        let (ok, text) = read_outcome(&std::fs::read_to_string(&outcome).expect("a refusal is answered into the outcome file too"));
        assert!(!ok && text.contains("win32"), "the machine's own refusal is not in the answer: {text}");
        assert!(!root.exists(), "the refused run left a pin of its own behind: {}", root.display());
        let _ = std::fs::remove_file(&outcome);
    }

    /// The words a naming act answers with: the name the volume carries, and nothing invented for a volume
    /// named to nothing.
    #[test]
    fn the_words_of_a_naming_act_name_the_volume_s_own_or_none() {
        assert_eq!(named_words("FAMILY", ""), "The volume's name is now FAMILY.");
        assert_eq!(named_words("FAMILY", "The longer name it is called stands pinned in autorun.inf and desktop.ini"), "The volume's name is now FAMILY. The longer name it is called stands pinned in autorun.inf and desktop.ini.");
        assert_eq!(named_words("", ""), "The volume carries no name of its own.");
    }

    /// A privileged icon run that was given no folder is refused with the outcome file written, so the window
    /// never has to tell a refusal apart from a run that never started.
    #[test]
    fn a_privileged_icon_run_naming_no_folder_answers_a_refusal() {
        let outcome = outcome_path(ICON);
        let _ = std::fs::remove_file(&outcome);
        assert_eq!(execute(&[ICON.into(), OUTCOME.into(), outcome.display().to_string()]), 1, "a privileged icon run with no folder claimed success");
        let (ok, text) = read_outcome(&std::fs::read_to_string(&outcome).expect("a refusal is answered into the outcome file too"));
        assert!(!ok && !text.is_empty(), "the refusal was answered as {ok} with {text:?}");
        let _ = std::fs::remove_file(&outcome);
    }

    #[test]
    #[cfg(windows)]
    fn only_an_engine_command_of_the_engine_s_own_closed_set_reaches_the_engine() {
        let good = ["F:", "/ENGINE", "/FS:FAT32", "/A:8192", "/FULL", "/NoTrim", "/Y"].map(String::from).to_vec();
        guard_engine_command(&good).expect("the closed engine command stands");
        let foreign: Vec<Vec<String>> = vec![
            ["F:", "/ENGINE", "/FS:FAT32", "/Q", "/Y"].map(String::from).to_vec(),
            ["F:", "/ENGINE", "/FS:FAT32", "/A:16384", "/Y"].map(String::from).to_vec(),
            ["F:", "/ENGINE", "/FS:FAT32", "/A:512", "/Y"].map(String::from).to_vec(),
            ["F:", "/ENGINE", "/FS:EXFAT", "/A:8192", "/Y"].map(String::from).to_vec(),
            ["F:", "/ENGINE", "/FS:FAT32", "/P:1", "/Y"].map(String::from).to_vec(),
            ["F:", "/ENGINE", "/ENGINE", "/FS:FAT32", "/Y"].map(String::from).to_vec(),
            ["F:", "/FS:FAT32", "/A:8192", "/Y"].map(String::from).to_vec(),
            ["F:", "/ENGINE", "/FS:FAT32", "/FS:FAT32", "/Y"].map(String::from).to_vec(),
        ];
        for list in foreign {
            assert!(guard_engine_command(&list).is_err(), "{list:?} passed the engine guard");
        }
    }

    #[test]
    #[cfg(windows)]
    fn the_engine_command_names_quick_as_the_engine_understands_it_and_only_answered_units() {
        let stick = Volume { device: "f:".into(), drive_size: 64_097_484_800, removable: true, ..Default::default() };
        let quick = engine_format_arguments(&stick, FileSystem::Fat32, &[(FormatOption::AllocationUnit, Value::Bytes(8192)), (FormatOption::Quick, Value::On)]).unwrap();
        assert_eq!(quick.join(" "), "F: /ENGINE /FS:FAT32 /A:8192 /Y", "quick is the engine's own default: it names nothing, and the tool's /Q never travels here");
        let full = engine_format_arguments(&stick, FileSystem::Fat32, &[(FormatOption::AllocationUnit, Value::Bytes(8192)), (FormatOption::Quick, Value::Off), (FormatOption::Trim, Value::Off)]).unwrap();
        assert_eq!(full.join(" "), "F: /ENGINE /FS:FAT32 /A:8192 /FULL /NoTrim /Y");
        assert!(engine_format_arguments(&stick, FileSystem::Fat32, &[(FormatOption::AllocationUnit, Value::Bytes(16384))]).is_err(), "a unit this machine has not answered the engine with is refused before a command exists");
        assert!(engine_format_arguments(&stick, FileSystem::Fat32, &[(FormatOption::Overwrite, Value::Count(1))]).is_err(), "the engine names no overwrite parameter");
        assert!(engine_format_arguments(&stick, FileSystem::ExFat, &[]).is_err(), "only FAT32 rides the engine");
        assert!(engine_format_arguments(&Volume { device: "f:".into(), drive_size: 30_000_000_000, ..Default::default() }, FileSystem::Fat32, &[]).is_err(), "a FAT32 the tool's own band carries never takes the engine path");
    }
}
