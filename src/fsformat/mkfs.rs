//! What the tools **over there** say about themselves (README: *Over there every mkfs this machine has, with
//! every option it names*). Every `mkfs.<type>` program this machine has is offered — the file systems this
//! program knows by name and every other one alike — and each is asked for its own usage text. Every switch
//! that text names becomes a row of the format window, and whether a switch takes a value is **measured**:
//! the tool is started with that switch alone and no device, which no format tool answers by writing
//! anything, and the getopt answer *option requires an argument* says that it takes one. The privileged run
//! asks the tool for its usage again for itself and obeys only the switches that usage names, in the one
//! shape this module builds: switches with their values, then the one device.
//!
//! The parse, the gate and the path lookup are **cross-platform on purpose**: they are the whole rule, and
//! the tests below hold them to the usage texts real tools printed (tests/fixtures/mkfs). What only a Linux
//! machine can answer — which tools it has and what they print — lives in the functions marked
//! `not(windows)`.

use super::FileSystem;
use std::path::PathBuf;

/// One switch line as a tool's own usage text names it: every spelling that line spells out, whether the
/// switch takes a value, whether that value may be left out, and the tool's own words for it (the rest of the
/// line).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub spellings: Vec<String>,
    pub takes_value: bool,
    /// The value may be left out (`--mbr[=y|n|a]`): the switch then stands bare, and a value given rides
    /// attached to it, the one shape getopt reads an optional value in.
    pub optional: bool,
    pub words: String,
}

impl Row {
    /// Whether this line names `spelling` as one of its spellings.
    pub fn names(&self, spelling: &str) -> bool { self.spellings.iter().any(|s| s == spelling) }
}

/// The switches a usage text names. A line counts when it starts with a spelling; its spellings are the
/// leading `-…` tokens (with a trailing comma and an `=PLACEHOLDER` cut off), it takes a value when a
/// placeholder stands after them, when one of its own spellings already carries an `=`, or when the word
/// after the flag is spelled like a placeholder rather than like prose. The tool's help and version switches
/// are left out: they are how this module reads the text, not a choice for a format.
pub fn parse(text: &str) -> Vec<Row> {
    let mut rows: Vec<Row> = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim_start();
        if !trimmed.starts_with('-') || trimmed.starts_with("---") { continue; }
        let mut spellings: Vec<String> = Vec::new();
        let (mut takes_value, mut optional) = (false, false);
        let mut words: Vec<&str> = Vec::new();
        for token in trimmed.split_whitespace() {
            // `-L | --volume-label=label` (exfatprogs) separates two spellings of one switch with a bar.
            if words.is_empty() && !spellings.is_empty() && token == "|" { continue; }
            if words.is_empty() && let Some((head, placeholder, bracketed)) = spelling_of(token) {
                spellings.push(head);
                if !placeholder.is_empty() { takes_value = true; }
                optional |= bracketed;
                continue;
            }
            if words.is_empty() && !spellings.is_empty() && reads_as_placeholder(token) { takes_value = true; continue; }
            words.push(token);
        }
        spellings.retain(|spelling| !is_help(spelling));
        if spellings.is_empty() { continue; }
        let row = Row { spellings, takes_value, optional, words: words.join(" ") };
        if !rows.iter().any(|held| held.spellings == row.spellings) { rows.push(row); }
    }
    // The synopsis shape (`Usage: mke2fs [-b block-size] [-c|-l filename] [-jnqvDFSV] device`), which
    // e2fsprogs, xfsprogs, nilfs-utils, ocfs2-tools and apfsprogs print instead of a line per switch: every
    // bracket names its switches, and a word after one is the value it takes.
    // A tool printing both shapes (jfsutils: `[-L vol_label]` above, `-L vol_label  Set volume label` below)
    // has its synopsis say what its lines leave unsaid: a word after a switch in a bracket is its value.
    for row in synopsis(text) {
        match rows.iter_mut().find(|held| row.spellings.iter().any(|spelling| held.names(spelling))) {
            Some(held) => held.takes_value |= row.takes_value,
            None => rows.push(row),
        }
    }
    rows
}

/// The rows a synopsis names, one bracket at a time. A bracket that opens on a dash names a switch, and
/// alternatives in it are split where the next one opens on a dash as well (`-c|-l filename`), so a `|`
/// between two values (`crc=0|1`) stays part of the value. A cluster of single letters (`-jnqvDFSV`) is that
/// many bare switches. A bracket that opens on a dash inside a bracket still open is a new bracket: xfsprogs
/// leaves one of its brackets unclosed, and every switch after it would be lost otherwise.
fn synopsis(text: &str) -> Vec<Row> {
    let mut groups: Vec<String> = Vec::new();
    let mut depth = 0usize;
    let mut current = String::new();
    let chars: Vec<char> = text.chars().collect();
    for (at, c) in chars.iter().copied().enumerate() {
        match c {
            '[' if depth > 0 && chars.get(at + 1) == Some(&'-') => {
                groups.push(std::mem::take(&mut current));
                depth = 1;
            }
            '[' => {
                if depth > 0 { current.push(c); }
                depth += 1;
            }
            ']' if depth > 0 => {
                depth -= 1;
                if depth == 0 { groups.push(std::mem::take(&mut current)); } else { current.push(c); }
            }
            _ if depth > 0 => current.push(c),
            _ => {}
        }
    }
    let mut rows: Vec<Row> = Vec::new();
    for group in groups {
        let group = group.split_whitespace().collect::<Vec<_>>().join(" ");
        if !group.starts_with('-') { continue; }
        for alternative in split_alternatives(&group) {
            let mut tokens = alternative.split_whitespace();
            let Some(first) = tokens.next() else { continue };
            let rest: Vec<&str> = tokens.collect();
            let Some((spelling, placeholder, bracketed)) = spelling_of(first) else { continue };
            let letters = &spelling[1..];
            if !spelling.starts_with("--") && letters.len() > 1 && rest.is_empty() && placeholder.is_empty() {
                for letter in letters.chars() {
                    let one = format!("-{letter}");
                    if !is_help(&one) && !rows.iter().any(|row| row.names(&one)) { rows.push(Row { spellings: vec![one], takes_value: false, optional: false, words: String::new() }); }
                }
                continue;
            }
            if is_help(&spelling) || rows.iter().any(|row| row.names(&spelling)) { continue; }
            rows.push(Row { spellings: vec![spelling], takes_value: !placeholder.is_empty() || first.contains('=') || !rest.is_empty(), optional: bracketed, words: rest.join(" ") });
        }
    }
    rows
}

/// The alternatives of one bracket, split at each `|` that a dash follows.
fn split_alternatives(group: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut nested = 0usize;
    let chars: Vec<char> = group.chars().collect();
    for (at, c) in chars.iter().copied().enumerate() {
        match c {
            '[' => nested += 1,
            ']' => nested = nested.saturating_sub(1),
            '|' if nested == 0 && chars[at + 1..].iter().find(|c| !c.is_whitespace()) == Some(&'-') => {
                out.push(String::new());
                continue;
            }
            _ => {}
        }
        if let Some(last) = out.last_mut() { last.push(c); }
    }
    out.into_iter().map(|part| part.trim().to_string()).filter(|part| !part.is_empty()).collect()
}

/// The token as a switch's spelling, cut to what stands before an `=` and behind a trailing comma, together
/// with any placeholder the token itself carries after the `=` and whether a bracket opened before that `=`
/// (`--mbr[=y|n|a]`), which is the tool saying the value may be left out. A spelling is dashes, then letters,
/// digits, dashes or underscores — opening with an alphanumeric and closing on one, so a bare `-`, a line's
/// `--`, a dangling `-x-` and a slash are prose and not switches.
fn spelling_of(token: &str) -> Option<(String, &str, bool)> {
    let (head, placeholder) = token.split_once('=').unwrap_or((token, ""));
    let head = head.trim_end_matches(',');
    let (head, bracketed) = match head.strip_suffix('[') { Some(head) if !placeholder.is_empty() => (head, true), _ => (head, false) };
    if head.len() < 2 || !head.starts_with('-') || head.starts_with("-/") { return None; }
    let body = head.trim_start_matches('-');
    let valid = body.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        && body.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
        && body.ends_with(|c: char| c.is_ascii_alphanumeric() || c == '_');
    valid.then(|| (head.to_string(), placeholder, bracketed))
}

/// Whether the word after a switch is the tool naming its own value (`SECTORS`, `NUM`, `[COUNT]`) and not the
/// beginning of a sentence (`Check the device`) — and not a stray dash of its own.
fn reads_as_placeholder(token: &str) -> bool {
    let inner = token.trim_start_matches('[').trim_end_matches(']');
    !inner.is_empty() && inner.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_' || c == '-') && inner.chars().any(|c| c.is_ascii_alphanumeric())
}

/// The switches that only explain the tool.
fn is_help(spelling: &str) -> bool { matches!(spelling, "-h" | "-?" | "--help" | "--usage" | "-V" | "--version") }

/// The row a tool names for the volume's label, where it names one: a switch that takes a value and whose
/// spellings or words say *label* or *volume name*, ahead of every row that labels a single device of a
/// multi-device file system or the code page a label is written in. The name entry of the format window
/// answers this row, so the tool writes the name itself.
pub fn label_row(rows: &[Row]) -> Option<&Row> {
    let score = |row: &Row| -> i32 {
        if !row.takes_value { return i32::MIN; }
        let words = row.words.to_lowercase();
        let mut score = 0;
        if row.names("-L") { score += 3; }
        if row.spellings.iter().any(|spelling| ["fs_label", "volume-label", "volume_label", "vname", "volume-name"].iter().any(|word| spelling.contains(word))) { score += 3; }
        if row.names("--label") { score += 2; }
        if ["volume name", "volume label", "filesystem label", "file system label"].iter().any(|word| words.contains(word)) || words.trim() == "label" { score += 2; }
        if words.contains("label") { score += 1; }
        if ["device label", "disk label", "encode label", "device or label"].iter().any(|word| words.contains(word)) { score -= 5; }
        score
    };
    rows.iter().filter(|row| score(row) >= 2).max_by_key(|row| score(row))
}

/// The switches the window arrives with ticked for a type, each with the value it carries. `mkfs.fat` and
/// `mkfs.msdos` ask FAT16 and `mkfs.vfat` FAT32, the file systems their words name; and the tools that refuse
/// a device which already holds a file system unless told to overwrite it arrive told so, since the window
/// has asked the person before anything runs — measured on a loop device holding NTFS: mkfs.btrfs, mkfs.xfs
/// and mkfs.f2fs refused without `-f`, while mke2fs, mkfs.fat, mkfs.exfat, mkfs.ntfs and mkudffs wrote over it.
/// And the tools that ask on their own input whether to go on arrive told not to ask, since the privileged run
/// hands them no input and an unanswered question is a refusal — measured on an SD card on 2026-11-29:
/// mkfs.jfs and mkfs.reiserfs stopped at *Continue (y/n)* until `-q`, mkfs.gfs2 at *Are you sure you want to
/// proceed? [y/n]* until `-O`.
pub fn presets(kind: &str) -> &'static [(&'static str, Option<&'static str>)] {
    match kind {
        "fat" | "msdos" => &[("-F", Some("16"))],
        "vfat" => &[("-F", Some("32"))],
        "btrfs" | "xfs" | "f2fs" | "bcachefs" => &[("-f", None)],
        "jfs" | "reiserfs" => &[("-q", None)],
        "gfs2" => &[("-O", None)],
        _ => &[],
    }
}

/// The spelling a command names a row by: the short one where the row has one, since every getopt takes a
/// short switch and its value as two arguments, and the long one otherwise.
pub fn spelling(row: &Row) -> &str {
    row.spellings.iter().find(|spelling| !spelling.starts_with("--")).or(row.spellings.first()).map(String::as_str).unwrap_or_default()
}

/// The command of one format: the program, every chosen switch with the value given for it, and the one
/// device last. A long switch carries its value after an `=`, the one shape getopt takes for a value that is
/// optional as well as for one that is required.
pub fn command(program: &str, picks: &[(String, Option<String>)], device: &str) -> Vec<String> { command_with(&[], program, picks, device) }

/// The same, with the rows the tool answered: a short switch whose value may be left out carries a value given
/// to it attached (`-J8M`), since getopt reads the next argument as the device otherwise.
pub fn command_with(rows: &[Row], program: &str, picks: &[(String, Option<String>)], device: &str) -> Vec<String> {
    let mut out = vec![program.to_string()];
    for (switch, value) in picks {
        match value {
            Some(value) if switch.starts_with("--") => out.push(format!("{switch}={value}")),
            // An optional value rides on the long spelling where the row has one — the spelling it was measured
            // on — and attached to the short one where it has none.
            Some(value) if let Some(row) = rows.iter().find(|row| row.optional && row.names(switch)) => match row.spellings.iter().find(|spelling| spelling.starts_with("--")) {
                Some(long) => out.push(format!("{long}={value}")),
                None => out.push(format!("{switch}{value}")),
            },
            Some(value) => out.extend([switch.clone(), value.clone()]),
            None => out.push(switch.clone()),
        }
    }
    out.push(device.to_string());
    out
}

/// The command a run over there starts its tool with, held to the switches **that tool's own usage
/// named**, which the privileged run reads for itself: the program, then switches each followed by at most
/// one value, then the one device as the last argument. A switch the usage never named, a value spelled as a
/// switch or holding a control character, and a command without a device are refused before the tool exists
/// (README: *Formatting a volume*). Which switch takes a value is not this gate's question: a value it
/// cannot tell from a device would be the device, and the one device is the last argument by this shape.
pub fn guard(command: &[String], rows: &[Row]) -> Result<(), String> {
    let program = command.first().map(String::as_str).unwrap_or_default();
    let Some((device, middle)) = command.get(1..).and_then(|rest| rest.split_last()) else { return Err(format!("{program} was started without a device to write.")) };
    if device.is_empty() || device.starts_with('-') || device.chars().any(char::is_control) { return Err(format!("{device:?} is no device name.")); }
    let mut at = 0;
    while at < middle.len() {
        let argument = middle[at].as_str();
        let short_optional = rows.iter().filter(|row| row.optional).flat_map(|row| row.spellings.iter()).find(|spelling| spelling.len() == 2 && !spelling.starts_with("--") && argument.len() > 2 && argument.starts_with(spelling.as_str()));
        let (switch, attached) = match (argument.split_once('='), short_optional) {
            (Some((switch, value)), _) if switch.starts_with("--") => (switch, Some(value)),
            (_, Some(spelling)) => (spelling.as_str(), Some(&argument[2..])),
            _ => (argument, None),
        };
        if !switch.starts_with('-') || switch == "-" { return Err(format!("{program} was started with more than one device to write: {argument:?} and {device:?}.")); }
        if !rows.iter().any(|row| row.names(switch)) { return Err(format!("{switch:?} is not a switch {program}'s own usage named.")); }
        if let Some(value) = attached {
            if value.is_empty() || value.chars().any(char::is_control) { return Err(format!("the value of {switch} is not one: {value:?}.")); }
            at += 1;
            continue;
        }
        match middle.get(at + 1) {
            Some(value) if !value.starts_with('-') => {
                if value.is_empty() || value.chars().any(char::is_control) { return Err(format!("the value after {switch} is not one: {value:?}.")); }
                at += 2;
            }
            _ => at += 1,
        }
    }
    Ok(())
}

/// The folders the machine's own path names, plus where distributions put the tools only the administrator
/// runs: the `mkfs.<type>` programs live under an sbin that a desktop session's path often does not hold,
/// and missing a tool the machine has is the same lie as naming one it does not.
pub fn search_path(path: Option<&std::ffi::OsString>) -> Vec<PathBuf> {
    let separator = if cfg!(windows) { ';' } else { ':' };
    let mut dirs: Vec<PathBuf> = path.map(|value| value.to_string_lossy().split(separator).filter(|part| !part.is_empty()).map(PathBuf::from).collect()).unwrap_or_default();
    dirs.extend(["/usr/local/sbin", "/usr/sbin", "/sbin", "/usr/local/bin", "/usr/bin", "/bin"].map(PathBuf::from));
    dirs
}

/// Whether one of these folders holds `program` as a program — a file that stands, and on this kind of
/// machine one anyone may run. A file without that mark is somebody's data with a program's name. A link
/// is followed: distributions ship most of the `mkfs.<type>` names as links to their tool (`mkfs.vfat` to
/// `mkfs.fat`, `mkfs.ntfs` to `mkntfs`, `mkfs.udf` to `mkudffs`), and what runs is what the link names.
pub fn holds(dirs: &[PathBuf], program: &str) -> bool {
    dirs.iter().any(|dir| {
        let Ok(meta) = std::fs::metadata(dir.join(program)) else { return false };
        meta.is_file() && executable(&meta)
    })
}

#[cfg(unix)]
fn executable(meta: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn executable(_meta: &std::fs::Metadata) -> bool { true }

#[cfg(all(test, unix))]
mod path_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn a_program_stands_on_the_path_only_where_an_executable_file_of_its_name_stands() {
        let here = tempfile::tempdir().expect("a folder of its own");
        let file = here.path().join("mkfs.fat");
        std::fs::write(&file, "#!/bin/sh\n").expect("a file of the program's name");
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).expect("the mark of data, not of a program");
        assert!(!holds(&[here.path().to_path_buf()], "mkfs.fat"), "a file nobody may run is no program");
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).expect("the mark of a program");
        assert!(holds(&[here.path().to_path_buf()], "mkfs.fat"));
        assert!(!holds(&[here.path().to_path_buf()], "mkfs.ntfs"), "a name no folder holds is answered as absent");
        // The name a distribution ships as a link to its tool is that tool, and a link to nothing is nothing.
        std::os::unix::fs::symlink("mkfs.fat", here.path().join("mkfs.vfat")).expect("a link to the tool");
        assert!(holds(&[here.path().to_path_buf()], "mkfs.vfat"), "mkfs.vfat as the link to mkfs.fat it is on most machines");
        std::os::unix::fs::symlink("mkntfs", here.path().join("mkfs.ntfs")).expect("a link to a tool that is not there");
        assert!(!holds(&[here.path().to_path_buf()], "mkfs.ntfs"), "a dangling link runs nothing");
    }

    #[test]
    fn the_search_holds_the_session_s_path_and_the_administrator_s_folders() {
        let dirs = search_path(Some(&std::ffi::OsString::from("/home/me/bin:/opt/tools")));
        assert_eq!(&dirs[..2], [PathBuf::from("/home/me/bin"), PathBuf::from("/opt/tools")], "the session's own folders come first, in its own order");
        for sbin in ["/usr/local/sbin", "/usr/sbin", "/sbin"] {
            assert!(dirs.iter().any(|dir| *dir == PathBuf::from(sbin)), "{sbin} is missing, and mkfs lives there");
        }
        assert_eq!(search_path(None).len(), 6, "no path still answers the standard folders");
    }
}

#[cfg(all(test, not(unix)))]
mod path_tests {
    use super::*;

    #[test]
    fn the_search_holds_the_session_s_path_and_the_administrator_s_folders() {
        let dirs = search_path(Some(&std::ffi::OsString::from("A:\\bin;A:\\tools")));
        assert_eq!(&dirs[..2], [PathBuf::from("A:\\bin"), PathBuf::from("A:\\tools")], "this kind of machine separates its path with a semicolon");
        assert!(dirs.iter().any(|dir| *dir == PathBuf::from("/usr/sbin")), "the standard folders over there are searched as well, since the probe runs over there only");
    }
}

/// The environment variable naming the folders tools are looked for in, instead of the machine's own path —
/// the seam a scenario plants tools of its own in, so the window it drives answers the same on every machine.
pub const PATH_SEAM: &str = "FAILBRAUWSER_MKFS_PATH";

/// The `mkfs.<type>` names that build an image **from a folder** rather than format a volume: offering them
/// would hand a device to a program that wants a source tree and an output file.
const IMAGE_BUILDERS: &[&str] = &["cramfs", "jffs2", "erofs", "ubifs"];

/// One format program this machine has: the type its name gives (`ext4` for `mkfs.ext4`), its name, and
/// the file it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tool {
    pub kind: String,
    pub program: String,
    pub path: PathBuf,
}

impl Tool {
    /// The file system this program writes, where it is one this program knows by name — its label limit,
    /// the pin of a longer name and the device icon all answer to that.
    pub fn known(&self) -> Option<FileSystem> { known(&self.kind) }

    /// The word the window names it by: a known file system's own word (FAT32 for `mkfs.vfat`), and the
    /// type its name gives otherwise.
    pub fn word(&self) -> String { self.known().map(|fs| fs.word().to_string()).unwrap_or_else(|| self.kind.clone()) }
}

/// The file system a program's type names, for the ones this program knows: `fat` and `msdos` are FAT —
/// FAT16, as on Windows — and `vfat` is FAT32, which is how the window asks each of them by default.
pub fn known(kind: &str) -> Option<FileSystem> {
    match kind {
        "fat" | "msdos" => Some(FileSystem::Fat),
        "vfat" => Some(FileSystem::Fat32),
        "exfat" => Some(FileSystem::ExFat),
        "ntfs" => Some(FileSystem::Ntfs),
        "udf" => Some(FileSystem::Udf),
        _ => None,
    }
}

/// The format programs these folders hold, each type once — the first folder that holds it wins, as a
/// path search does — in the order a person looks for them: the file systems this program knows by name
/// first, then every other one by its type, each word once. A name with a second dot (`mkfs.fuse.bcachefs`) is a mount
/// helper's alias of another tool, and an image builder takes a folder, not a volume, so neither is offered.
pub fn discover(dirs: &[PathBuf]) -> Vec<Tool> {
    let mut tools: Vec<Tool> = Vec::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else { continue };
        let mut names: Vec<String> = entries.filter_map(|entry| entry.ok()).map(|entry| entry.file_name().to_string_lossy().to_string()).collect();
        names.sort();
        for name in names {
            let Some(kind) = name.strip_prefix("mkfs.") else { continue };
            if kind.is_empty() || kind.contains('.') || IMAGE_BUILDERS.contains(&kind) || tools.iter().any(|tool| tool.kind == kind) { continue; }
            if !holds(std::slice::from_ref(dir), &name) { continue; }
            let tool = Tool { kind: kind.to_string(), program: name.clone(), path: dir.join(&name) };
            // `mkfs.msdos` is `mkfs.fat` under another name, and both write FAT: the window names one.
            if tools.iter().any(|held| held.word() == tool.word()) { continue; }
            tools.push(tool);
        }
    }
    let rank = |tool: &Tool| tool.known().map(|fs| FileSystem::all().iter().position(|known| *known == fs).unwrap_or(usize::MAX)).unwrap_or(usize::MAX);
    tools.sort_by(|a, b| rank(a).cmp(&rank(b)).then_with(|| a.kind.cmp(&b.kind)));
    tools
}

/// The folders tools are looked for in: the ones a scenario names, or the machine's own path and the
/// administrator's folders.
pub fn tool_dirs() -> Vec<PathBuf> {
    match std::env::var_os(PATH_SEAM).filter(|value| !value.is_empty()) {
        Some(value) => std::env::split_paths(&value).collect(),
        None => search_path(std::env::var_os("PATH").as_ref()),
    }
}

/// Every format program this machine has.
pub fn tools() -> Vec<Tool> { discover(&tool_dirs()) }

/// The program of that name or of that word, where this machine has it.
pub fn find(name: &str) -> Option<Tool> { tools().into_iter().find(|tool| tool.program == name || tool.word() == name) }

/// The known file systems whose program this machine has — what a volume's record is offered over there.
pub fn file_systems() -> Vec<FileSystem> {
    let mut out: Vec<FileSystem> = Vec::new();
    for fs in tools().iter().filter_map(Tool::known) { if !out.contains(&fs) { out.push(fs); } }
    out
}

/// A tool's usage text, whichever of `--help` and `-h` names more switches: `mkfs.gfs2 --help` only points
/// at `-h`. Started through the reading funnel like every other read: no window, the C locale, and it ends
/// with this instance.
pub fn usage(path: &std::path::Path) -> String {
    let asked = |flag: &str| crate::vcs::run::ask(&path.to_string_lossy(), std::path::Path::new("/"), &[flag]).text;
    let (long, short) = (asked("--help"), asked("-h"));
    if parse(&short).len() > parse(&long).len() { short } else { long }
}

/// Whether a switch takes a value, measured: the tool is started with that switch alone and no device —
/// which no format program answers by writing anything — and getopt's own *requires an argument* is the
/// answer that it takes one.
pub fn takes_value(path: &std::path::Path, switch: &str) -> bool {
    let answer = crate::vcs::run::ask(&path.to_string_lossy(), std::path::Path::new("/"), &[switch]).text;
    requires_argument(&answer)
}

/// Whether a tool's answer says the switch it was given takes no value: getopt's own words for a long switch
/// handed `--switch=value` when it names none.
pub fn refuses_value(answer: &str) -> bool {
    let answer = answer.to_lowercase();
    ["doesn't allow an argument", "does not allow an argument", "does not take an argument", "doesn't take an argument", "takes no argument"].iter().any(|words| answer.contains(words))
}

/// Whether a bare long switch takes a value it may be left without, from three answers of the tool without a
/// device: the switch bare, the switch with a value, and a switch no tool names with a value. A value that
/// changes nothing the tool answers went through its parse; a tool that answers an unknown switch the same
/// way says nothing at all, and getopt's own refusal is a refusal whatever else the answers say.
pub fn optional_by_answers(bare: &str, valued: &str, unknown: &str) -> bool {
    !refuses_value(valued) && bare == valued && unknown != bare
}

/// A tool's answer to these arguments and no device, which no format program answers by writing anything.
fn answer_without_device(path: &std::path::Path, arguments: &[String]) -> String {
    crate::vcs::run::ask(&path.to_string_lossy(), std::path::Path::new("/"), arguments).text
}

/// Whether a tool's answer says the switch it was given wants a value.
pub fn requires_argument(answer: &str) -> bool {
    let answer = answer.to_lowercase();
    ["requires an argument", "requires a parameter", "requires a value", "argument required", "missing argument", "needs an argument"].iter().any(|words| answer.contains(words))
}

/// The rows of one program: its usage parsed, and every switch the text left ambiguous measured. Read once
/// per program and run.
pub fn rows(tool: &Tool) -> Vec<Row> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<PathBuf, Vec<Row>>>> = std::sync::OnceLock::new();
    let map = CACHE.get_or_init(std::sync::Mutex::default);
    if let Some(held) = map.lock().ok().and_then(|held| held.get(&tool.path).cloned()) { return held; }
    let mut rows = parse(&usage(&tool.path));
    // One start per ambiguous switch, eight at a time: a tool that names fifty switches is measured in the
    // time of seven starts rather than fifty.
    let ambiguous: Vec<usize> = (0..rows.len()).filter(|at| !rows[*at].takes_value).collect();
    for chunk in ambiguous.chunks(8) {
        let answers: Vec<(usize, bool)> = std::thread::scope(|scope| {
            let started: Vec<_> = chunk.iter().map(|at| { let (at, switch) = (*at, spelling(&rows[*at]).to_string()); let path = &tool.path; scope.spawn(move || (at, takes_value(path, &switch))) }).collect();
            started.into_iter().filter_map(|handle| handle.join().ok()).collect()
        });
        for (at, takes) in answers { rows[at].takes_value = takes; }
    }
    // A bare switch with a long spelling may still take a value it can be left without (`--spartable` of
    // udftools sets a count it never spells out): getopt refuses a value only where the switch takes none.
    let bare: Vec<(usize, String)> = (0..rows.len()).filter(|at| !rows[*at].takes_value).filter_map(|at| rows[at].spellings.iter().find(|s| s.starts_with("--")).map(|s| (at, s.clone()))).collect();
    let unknown = if bare.is_empty() { String::new() } else { answer_without_device(&tool.path, &["--zz-no-such-switch=1".to_string()]) };
    for chunk in bare.chunks(8) {
        let answers: Vec<(usize, bool)> = std::thread::scope(|scope| {
            let started: Vec<_> = chunk.iter().map(|(at, switch)| { let (at, switch, path, unknown) = (*at, switch.clone(), &tool.path, &unknown); scope.spawn(move || (at, optional_by_answers(&answer_without_device(path, std::slice::from_ref(&switch)), &answer_without_device(path, &[format!("{switch}=1")]), unknown))) }).collect();
            started.into_iter().filter_map(|handle| handle.join().ok()).collect()
        });
        for (at, optional) in answers { if optional { rows[at].takes_value = true; rows[at].optional = true; } }
    }
    if let Ok(mut map) = map.lock() { map.insert(tool.path.clone(), rows.clone()); }
    rows
}

/// Reads the rows of every tool this machine has, so a format window finds them ready when a person
/// chooses one: started in the background when the window opens.
pub fn warm() {
    std::thread::spawn(|| { for tool in tools() { let _ = rows(&tool); } });
}

/// The switches of one program as the privileged run reads them for itself: the usage alone, since its gate
/// asks only which switches the usage named.
pub fn named_switches(tool: &Tool) -> Vec<Row> { parse(&usage(&tool.path)) }

#[cfg(test)]
mod tests {
    use super::*;

    /// dosfstools' own layout: short flags, an uppercase placeholder for the values, prose for the rest.
    const FAT: &str = "Usage: mkfs.fat [OPTIONS] TARGET [SIZE]\n\
        Create FAT filesystems.\n\
        \t-a\tAlign data structures\n\
        \t-b OFFSET\tSet the offset, in sectors, to the beginning\n\
        \t-c\tCheck the device for bad clusters\n\
        \t-C\tCreate the file TARGET of specified size\n\
        \t-F SIZE\tSelect FAT size SIZE (12, 16 or 32)\n\
        \t-s SECTORS\tNumber of sectors per cluster\n\
        \t-S SIZE\tNumber of bytes per sector\n";

    /// ntfs-3g's own layout: a short and a long spelling share one line, separated by a comma.
    const NTFS: &str = "Usage: mkfs.ntfs [options] device [sectors]\n\
        Options:\n\
        -f, --force       Force to proceed even if the device looks busy\n\
        -l, --loss-log FILE   Print the log of lost clusters\n\
        -Q, --quick       Quick format - does not initialize the MFT zone\n\
        -s, --size        Force the file system size\n\
        -v, --verbose     Verbose output\n\
        -h, --help        Display this help\n";

    /// exfatprogs' own layout: the value rides on the long spelling after an `=`.
    const EXFAT: &str = "Usage: mkfs.exfat [options] device\n\
        \t-f, --full                Perform a full format [default: quick]\n\
        \t-b, --byte-align=N        Cluster byte alignment\n\
        \t-c, --chunksize=N         Set number of bytes read or written at a time\n\
        \t-L, --label=STRING        Volume label\n\
        \t-V, --version             Print version and exit\n";

    #[test]
    fn a_tool_s_usage_lines_become_rows_that_carry_its_own_words() {
        let rows = parse(FAT);
        let check = rows.iter().find(|row| row.names("-c")).expect("mkfs.fat names -c");
        assert!(!check.takes_value, "-c stands alone");
        assert_eq!(check.words, "Check the device for bad clusters");
        let sectors = rows.iter().find(|row| row.names("-s")).expect("mkfs.fat names -s");
        assert!(sectors.takes_value, "SECTORS names a value");
        assert!(rows.iter().all(|row| !row.names("-") && !row.names("Usage:")), "prose lines name no switch");
        assert!(rows.iter().any(|row| row.names("-a")), "a bare flag's prose line is prose about a switch");
        let rows = parse(NTFS);
        let quick = rows.iter().find(|row| row.names("-Q")).expect("mkfs.ntfs names -Q");
        assert_eq!(quick.spellings, ["-Q", "--quick"], "one line, two spellings, the comma cut away");
        assert!(!quick.takes_value);
        assert!(quick.words.starts_with("Quick format"), "the tool's own words ride with its switch");
        assert!(rows.iter().all(|row| !row.names("-h") && !row.names("--help")), "the tool explains itself with a switch that is no choice");
        assert!(parse(NTFS).iter().find(|row| row.names("-l")).is_some_and(|row| row.takes_value), "an uppercase placeholder after the spellings names a value");
        let rows = parse(EXFAT);
        let align = rows.iter().find(|row| row.names("--byte-align")).expect("mkfs.exfat names --byte-align=N");
        assert!(align.takes_value, "an =PLACEHOLDER on the spelling names a value");
        assert_eq!(align.spellings, ["-b", "--byte-align"]);
        assert!(rows.iter().find(|row| row.names("-f")).is_some_and(|row| !row.takes_value), "-f stands alone and its [default: quick] is prose");
    }

    /// A value the tool's own text brackets after an `=` may be left out (`--mbr[=y|n|a]` of dosfstools,
    /// `--lock[=<mode>]` of util-linux): the switch is a row, it has an entry, and nothing has to be typed into
    /// it. Before, the bracket made the spelling unreadable and the whole switch was missing from the window.
    #[test]
    fn a_value_the_usage_brackets_after_an_equals_sign_may_be_left_out() {
        let fat = parse(&fixture("mkfs.fat.txt"));
        let mbr = row(&fat, "--mbr");
        assert!(mbr.takes_value && mbr.optional, "{mbr:?}");
        assert!(mbr.words.starts_with("Fill (fake) MBR"), "{mbr:?}");
        for file in ["mkfs.minix.txt", "mkfs.bfs.txt"] {
            let lock = parse(&fixture(file));
            let lock = row(&lock, "--lock");
            assert!(lock.takes_value && lock.optional, "{file}: {lock:?}");
        }
        // A value that has to be given is no optional one.
        assert!(!row(&fat, "-s").optional);
        assert!(!row(&parse(EXFAT), "--byte-align").optional);
    }

    /// The measure of an optional value where the text does not bracket it (`--spartable` of udftools takes a
    /// count it never spells out): handed a value, the switch answers exactly as it does bare — the parse went
    /// past it to the missing device — while the tool does answer a switch it does not know differently.
    /// Measured on 2026-11-29: mkfs.exfat prints its usage for a refused value and for a missing device alike,
    /// so only that third answer tells the two apart.
    #[test]
    fn a_switch_takes_an_optional_value_where_a_value_changes_nothing_the_tool_answers() {
        let usage = "Usage: mkudffs [options] device";
        assert!(optional_by_answers(usage, usage, "mkudffs: unrecognized option '--zz'"), "udftools' --spartable");
        assert!(!optional_by_answers(usage, "mkfs.udf: option '--vat' doesn't allow an argument", "unrecognized"), "getopt's refusal");
        assert!(!optional_by_answers("missing device", "Usage: mkfs.exfat", "Usage: mkfs.exfat"), "exfatprogs answers a refused value with its usage");
        assert!(!optional_by_answers(usage, usage, usage), "a tool that answers every switch alike says nothing about any of them");
        assert!(refuses_value("mkfs.btrfs: option '--reflink' doesn't allow an argument\nusage: ..."));
        assert!(refuses_value("mkfs: option does not take an argument: reflink"));
        assert!(!refuses_value("mkudffs: Error: Device not specified"), "a tool that read the value answers about something else");
    }

    /// A value that may be left out travels attached to its switch, the one shape getopt reads such a value
    /// in, and leaving it out leaves the bare switch; the gate reads the attached short shape as that switch.
    #[test]
    fn an_optional_value_rides_attached_or_not_at_all() {
        let rows = vec![
            Row { spellings: vec!["-J".into()], takes_value: true, optional: true, words: String::new() },
            Row { spellings: vec!["--mbr".into()], takes_value: true, optional: true, words: String::new() },
            Row { spellings: vec!["-f".into(), "--force".into()], takes_value: true, optional: true, words: String::new() },
            Row { spellings: vec!["-L".into()], takes_value: true, optional: false, words: String::new() },
        ];
        let picks = vec![("-J".to_string(), Some("8M".to_string())), ("--mbr".to_string(), None), ("-f".to_string(), Some("1".to_string())), ("-L".to_string(), Some("x".to_string()))];
        let command = command_with(&rows, "mkfs.x", &picks, "/dev/sdz1");
        assert_eq!(command, ["mkfs.x", "-J8M", "--mbr", "--force=1", "-L", "x", "/dev/sdz1"], "a row with a long spelling takes its optional value there");
        assert_eq!(guard(&command, &rows), Ok(()));
        assert!(guard(&["mkfs.x".into(), "-Lx".into(), "/dev/sdz1".into()], &rows).is_err(), "only a switch whose value may be left out is read attached");
    }

    #[test]
    fn a_usage_that_answers_nothing_readable_names_no_switch_at_all() {
        assert_eq!(parse(""), Vec::new(), "no words name nothing");
        assert_eq!(parse("Some banner.\nAnother line, no dash in front.\n"), Vec::new(), "prose is no usage");
        assert_eq!(parse("mkfs.whatever --help\n"), Vec::new(), "a usage that only explains itself hands no choice");
        // Malformed and adversarial shapes degrade to no rows, never to a row of their own invention.
        assert_eq!(parse("-\n--\n-\n\n   -x-\t-\t-\n-h -? --help --usage\n"), Vec::new());
        assert_eq!(parse("--—broken -x\n").iter().filter(|row| row.spellings.iter().any(|s| s.starts_with("--—"))).count(), 0);
    }

    /// The usage text a real tool printed (tests/fixtures/mkfs, VERSIONS.txt says which).
    fn fixture(name: &str) -> String {
        std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mkfs").join(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
    }

    fn row<'a>(rows: &'a [Row], spelling: &str) -> &'a Row {
        rows.iter().find(|row| row.names(spelling)).unwrap_or_else(|| panic!("no row names {spelling}: {rows:?}"))
    }

    /// Every tool this machine had answered with rows, in the shape it printed — a line per switch, or a
    /// synopsis of brackets — and the switches a person needs most stand among them with the right shape.
    #[test]
    fn every_preset_is_a_switch_the_tool_s_own_usage_names_as_it_is_given() {
        for (kind, file) in [("fat", "mkfs.fat.txt"), ("msdos", "mkfs.fat.txt"), ("vfat", "mkfs.fat.txt"), ("btrfs", "mkfs.btrfs.txt"), ("xfs", "mkfs.xfs.txt"), ("f2fs", "mkfs.f2fs.txt"), ("bcachefs", "mkfs.bcachefs.txt"), ("jfs", "mkfs.jfs.txt"), ("reiserfs", "mkfs.reiserfs.txt"), ("gfs2", "mkfs.gfs2.h.txt")] {
            let rows = parse(&fixture(file));
            assert!(!presets(kind).is_empty(), "{kind} arrives with nothing ticked");
            for (switch, value) in presets(kind) {
                assert_eq!(row(&rows, switch).takes_value, value.is_some(), "{kind}: {switch} is preset as the usage does not name it");
            }
        }
        assert!(presets("ext4").is_empty() && presets("ntfs").is_empty(), "a tool that overwrites without being told is told nothing");
        // The tools that ask on their own input whether to go on arrive told not to ask: the privileged run
        // gives them no input, and an unanswered question is a refusal (measured on 2026-11-29).
        assert_eq!(presets("jfs"), [("-q", None)]);
        assert_eq!(presets("reiserfs"), [("-q", None)]);
        assert_eq!(presets("gfs2"), [("-O", None)]);
    }

    #[test]
    fn every_real_tool_s_usage_becomes_its_rows() {
        let at_least = [("mkfs.fat.txt", 20), ("mkfs.exfat.txt", 15), ("mkfs.ntfs.txt", 15), ("mkfs.udf.txt", 30), ("mkfs.btrfs.txt", 20), ("mkfs.f2fs.txt", 20), ("mkfs.ext4.txt", 25), ("mkfs.xfs.txt", 15), ("mkfs.nilfs2.txt", 10), ("mkfs.ocfs2.txt", 15), ("mkfs.apfs.txt", 6), ("mkfs.jfs.txt", 7), ("mkfs.gfs2.h.txt", 10), ("mkfs.bcachefs.txt", 50), ("mkfs.hfsplus.txt", 10), ("mkfs.minix.txt", 5), ("mkfs.bfs.txt", 5), ("mkfs.reiserfs.txt", 10), ("mkfs.reiser4.txt", 8)];
        for (name, least) in at_least {
            let rows = parse(&fixture(name));
            assert!(rows.len() >= least, "{name} names {} rows, fewer than {least}: {rows:?}", rows.len());
            assert!(rows.iter().all(|row| row.spellings.iter().all(|s| s.starts_with('-') && !is_help(s))), "{name}: {rows:?}");
        }
        // e2fsprogs: the synopsis alone, alternatives, a cluster of bare switches and the values after them.
        let ext4 = parse(&fixture("mkfs.ext4.txt"));
        assert!(!row(&ext4, "-c").takes_value, "-c of [-c|-l filename] stands alone");
        assert!(row(&ext4, "-l").takes_value, "-l of [-c|-l filename] takes the file name");
        assert!(row(&ext4, "-b").takes_value && row(&ext4, "-L").takes_value && row(&ext4, "-O").takes_value);
        for bare in ["-j", "-n", "-q", "-v", "-D", "-F", "-S"] {
            assert!(!row(&ext4, bare).takes_value, "{bare} of [-jnqvDFSV] stands alone");
        }
        assert!(!ext4.iter().any(|row| row.names("-V")), "-V is how it tells its version");
        // xfsprogs: an unclosed bracket does not swallow the switches after it, and crc=0|1 is one value.
        let xfs = parse(&fixture("mkfs.xfs.txt"));
        for switch in ["-b", "-c", "-m", "-d", "-i", "-l", "-L", "-n"] {
            assert!(row(&xfs, switch).takes_value, "{switch} of mkfs.xfs takes its sub-options");
        }
        for bare in ["-f", "-K", "-N"] { assert!(!row(&xfs, bare).takes_value, "{bare}"); }
        // ocfs2-tools: long switches in brackets, one with a nested bracket of its own values.
        let ocfs2 = parse(&fixture("mkfs.ocfs2.txt"));
        assert!(!row(&ocfs2, "--dry-run").takes_value);
        assert!(row(&ocfs2, "--fs-feature-level").takes_value);
        assert!(row(&ocfs2, "--cluster-stack").takes_value);
        // exfatprogs: two spellings either side of a bar.
        let exfat = parse(&fixture("mkfs.exfat.txt"));
        assert_eq!(row(&exfat, "-L").spellings, ["-L", "--volume-label"]);
        assert!(row(&exfat, "-L").takes_value);
        // udftools: the long spelling first, with an empty value after its =.
        assert!(row(&parse(&fixture("mkfs.udf.txt")), "--label").takes_value);
    }

    /// The name entry answers the row each tool names for its label — never a label of one device among
    /// several, nor the code page a label is written in.
    #[test]
    fn the_label_row_is_the_one_each_tool_names_for_the_volume() {
        for (name, label) in [("mkfs.fat.txt", "-n"), ("mkfs.exfat.txt", "-L"), ("mkfs.ntfs.txt", "-L"), ("mkfs.btrfs.txt", "-L"), ("mkfs.ext4.txt", "-L"), ("mkfs.xfs.txt", "-L"), ("mkfs.f2fs.txt", "-l"), ("mkfs.udf.txt", "--label"), ("mkfs.nilfs2.txt", "-L"), ("mkfs.ocfs2.txt", "-L"), ("mkfs.apfs.txt", "-L"), ("mkfs.jfs.txt", "-L"), ("mkfs.bcachefs.txt", "-L"), ("mkfs.hfsplus.txt", "-v"), ("mkfs.bfs.txt", "--vname"), ("mkfs.reiserfs.txt", "-l"), ("mkfs.reiser4.txt", "-L")] {
            let mut rows = parse(&fixture(name));
            // f2fs prints `-l label` the way it prints `-f force overwrite`, and hfsprogs `-v volume name` the way
            // it prints `-s use case-sensitive filenames`; what tells them apart is the tool itself, measured on
            // 2026-11-27: `mkfs.f2fs -l` and `mkfs.hfsplus -v` answer "option requires an argument", `-f` and
            // `-s` do not. `rows` measures that over there; this test hands it those answers.
            let measured = match name { "mkfs.f2fs.txt" => Some("-l"), "mkfs.hfsplus.txt" => Some("-v"), _ => None };
            if let Some(switch) = measured { rows.iter_mut().filter(|row| row.names(switch)).for_each(|row| row.takes_value = true); }
            let found = label_row(&rows).unwrap_or_else(|| panic!("{name} names no label row: {rows:?}"));
            assert!(found.names(label), "{name}: the label row is {:?}, not {label}", found.spellings);
        }
        assert!(label_row(&parse(&fixture("mkfs.minix.txt"))).is_none(), "minix has no label, and nothing is made one");
    }

    /// The command and the gate read one shape: switches with their values, the one device last.
    #[test]
    fn the_command_names_the_chosen_switches_and_the_gate_obeys_only_named_ones() {
        let fat = parse(FAT);
        let command = super::command("mkfs.fat", &[("-F".into(), Some("16".into())), ("-c".into(), None), ("-s".into(), Some("8".into()))], "/dev/sdb1");
        assert_eq!(command, ["mkfs.fat", "-F", "16", "-c", "-s", "8", "/dev/sdb1"]);
        assert!(guard(&command, &fat).is_ok());
        let exfat = parse(EXFAT);
        let long = super::command("mkfs.exfat", &[("--label".into(), Some("Photos 2026".into())), ("--byte-align".into(), Some("4096".into()))], "/dev/sdb1");
        assert_eq!(long, ["mkfs.exfat", "--label=Photos 2026", "--byte-align=4096", "/dev/sdb1"], "a long switch carries its value after =");
        assert!(guard(&long, &exfat).is_ok());
        assert!(guard(&["mkfs.fat".into(), "-Z".into(), "/dev/sdb1".into()], &fat).is_err(), "a switch the usage never named");
        assert!(guard(&["mkfs.fat".into(), "--nope=1".into(), "/dev/sdb1".into()], &fat).is_err(), "nor a long one");
        assert!(guard(&["mkfs.fat".into(), "-c".into()], &fat).is_err(), "a switch is no device");
        assert!(guard(&["mkfs.fat".into()], &fat).is_err(), "no device, no format");
        assert!(guard(&["mkfs.fat".into(), "/dev/sdb1".into(), "8".into(), "/dev/sdc1".into()], &fat).is_err(), "a second device is no value of anything");
        assert!(guard(&["mkfs.fat".into(), "-F".into(), "1\u{7}6".into(), "/dev/sdb1".into()], &fat).is_err(), "a control character is no value");
        assert!(guard(&["mkfs.fat".into(), "-c".into(), "/dev/sdb\u{7}1".into()], &fat).is_err(), "nor a device name");
        assert!(guard(&["mkfs.fat".into(), "/dev/sdb1".into()], &[]).is_ok(), "the bare command of a tool whose usage read nothing");
        assert!(guard(&["mkfs.fat".into(), "-c".into(), "/dev/sdb1".into()], &[]).is_err(), "and nothing more");
    }

    #[test]
    fn a_tool_s_answer_says_whether_its_switch_takes_a_value() {
        assert!(requires_argument("mkfs.f2fs: option requires an argument -- 'b'\nUsage: ..."));
        assert!(requires_argument("mkfs.btrfs: option '--label' requires an argument"));
        assert!(!requires_argument("Usage: mkfs.f2fs [options] device [sectors]"), "the usage alone says nothing about the switch");
        assert!(!requires_argument(""));
    }
}

#[cfg(all(test, unix))]
mod discovery_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn program(dir: &std::path::Path, name: &str, script: &str) {
        let file = dir.join(name);
        std::fs::write(&file, script).expect("a program of this run's own");
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).expect("one anyone may run");
    }

    /// Every format program a folder holds is offered once by its type — the known file systems first — while
    /// a mount helper's alias, an image builder and a file nobody may run are not.
    #[test]
    fn every_mkfs_of_these_folders_is_offered_once_by_its_type() {
        let first = tempfile::tempdir().expect("a folder");
        let second = tempfile::tempdir().expect("another");
        for name in ["mkfs.ext4", "mkfs.vfat", "mkfs.btrfs", "mkfs.fuse.bcachefs", "mkfs.cramfs", "mkfs.ntfs"] { program(first.path(), name, "#!/bin/sh\n"); }
        program(second.path(), "mkfs.ext4", "#!/bin/sh\n");
        program(second.path(), "mkfs.zz", "#!/bin/sh\n");
        std::fs::write(second.path().join("mkfs.data"), "").expect("a file of a program's name");
        let tools = discover(&[first.path().to_path_buf(), second.path().to_path_buf()]);
        let words: Vec<String> = tools.iter().map(Tool::word).collect();
        assert_eq!(words, ["FAT32", "NTFS", "btrfs", "ext4", "zz"], "known first, in the table's order, then the rest by type");
        assert_eq!(tools.iter().find(|tool| tool.kind == "ext4").map(|tool| tool.path.parent().map(std::path::Path::to_path_buf)), Some(Some(first.path().to_path_buf())), "the first folder that holds a type wins");
    }

    /// Whether a switch takes a value is what the tool answers when it is started with that switch alone.
    #[test]
    fn whether_a_switch_takes_a_value_is_measured_of_the_tool() {
        let dir = tempfile::tempdir().expect("a folder");
        program(dir.path(), "mkfs.test", "#!/bin/sh\ncase \"$1\" in --help) printf -- '-b block size\\n-f force\\n' ;; -b) echo \"mkfs.test: option requires an argument -- 'b'\" >&2; exit 1 ;; *) echo 'Usage: mkfs.test [options] device' >&2; exit 1 ;; esac\n");
        let tool = discover(&[dir.path().to_path_buf()]).pop().expect("the program of this run");
        let rows = super::rows(&tool);
        assert!(rows.iter().find(|row| row.names("-b")).is_some_and(|row| row.takes_value), "-b answered that it requires an argument: {rows:?}");
        assert!(rows.iter().find(|row| row.names("-f")).is_some_and(|row| !row.takes_value), "-f did not: {rows:?}");
    }
}
