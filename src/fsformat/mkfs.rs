//! What the tools **over there** say about themselves (README: *Over there the same table is filled by the
//! tools that will do the work*). Every `mkfs.<type>` this machine has is asked for its own usage text, the
//! switches that text names are parsed, and only a switch a tool names for a row of the format table is ever
//! offered or obeyed for that row — both in this window and in the privileged run, which asks the same tool
//! again for itself rather than trusting words that travelled through a command line.
//!
//! The parse itself, the switch gate, the alias table and the path lookup are **cross-platform on purpose**:
//! they are the whole rule, and this machine can measure them against usage texts written down in the tests
//! below. What only a Linux machine can answer — which tools it has, what its tools actually print — lives in
//! the thin functions marked `not(windows)`, and none of that has ever been run here.

use super::{FormatOption, FileSystem};
use std::path::PathBuf;

/// One switch line as a tool's own usage text names it: every spelling that line spells out, whether the
/// switch takes a value, and the tool's own words for it (the rest of the line).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub spellings: Vec<String>,
    pub takes_value: bool,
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
        let mut takes_value = false;
        let mut words: Vec<&str> = Vec::new();
        for token in trimmed.split_whitespace() {
            if words.is_empty() && let Some((head, placeholder)) = spelling_of(token) {
                spellings.push(head);
                if !placeholder.is_empty() { takes_value = true; }
                continue;
            }
            if words.is_empty() && !spellings.is_empty() && reads_as_placeholder(token) { takes_value = true; continue; }
            words.push(token);
        }
        spellings.retain(|spelling| !is_help(spelling));
        if spellings.is_empty() { continue; }
        let row = Row { spellings, takes_value, words: words.join(" ") };
        if !rows.iter().any(|held| held.spellings == row.spellings) { rows.push(row); }
    }
    rows
}

/// The token as a switch's spelling, cut to what stands before an `=` and behind a trailing comma, together
/// with any placeholder the token itself carries after the `=`. A spelling is dashes, then letters, digits,
/// dashes or underscores — opening with an alphanumeric and closing on one, so a bare `-`, a line's `--`, a
/// dangling `-x-` and a slash are prose and not switches.
fn spelling_of(token: &str) -> Option<(String, &str)> {
    let (head, placeholder) = token.split_once('=').unwrap_or((token, ""));
    let head = head.trim_end_matches(',');
    if head.len() < 2 || !head.starts_with('-') || head.starts_with("-/") { return None; }
    let body = head.trim_start_matches('-');
    let valid = body.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        && body.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
        && body.ends_with(|c: char| c.is_ascii_alphanumeric() || c == '_');
    valid.then(|| (head.to_string(), placeholder))
}

/// Whether the word after a switch is the tool naming its own value (`SECTORS`, `NUM`, `[COUNT]`) and not the
/// beginning of a sentence (`Check the device`) — and not a stray dash of its own.
fn reads_as_placeholder(token: &str) -> bool {
    let inner = token.trim_start_matches('[').trim_end_matches(']');
    !inner.is_empty() && inner.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_' || c == '-') && inner.chars().any(|c| c.is_ascii_alphanumeric())
}

/// The switches that only explain the tool.
fn is_help(spelling: &str) -> bool { matches!(spelling, "-h" | "-?" | "--help" | "--usage" | "-V" | "--version") }

/// The row's alias over there: the flag a tool must name for this row of the table to stand there at all,
/// and whether that flag asks for the **off** state (`mkfs.fat -c` checks for bad clusters — full, not quick).
/// Only a bare switch is listed: a switch that takes a value names its unit in the tool's own words
/// (`mkfs.fat -s` counts sectors, `mkfs.ntfs -s` counts whole clusters), and no unit over there has been
/// read from a tool that answered — so nothing here hands a number into one. The row simply does not stand
/// until some measurement names that unit.
pub const fn alias(option: FormatOption, fs: FileSystem) -> Option<(&'static str, bool)> {
    use FormatOption::*;
    match (option, fs) {
        (Quick, FileSystem::Ntfs) => Some(("-Q", false)),
        (Quick, FileSystem::Fat) | (Quick, FileSystem::Fat32) => Some(("-c", true)),
        (Quick, FileSystem::ExFat) => Some(("-f", true)),
        _ => None,
    }
}

/// Whether the switch this alias names stands in `rows` — the tool's own answer, not this module's hope.
pub fn aliased(rows: &[Row], option: FormatOption, fs: FileSystem) -> Option<&'static str> {
    let (flag, _) = alias(option, fs)?;
    rows.iter().find(|row| !row.takes_value && row.names(flag)).map(|_| flag)
}

/// The command the run over there starts its tool with, checked against the switches **that tool's own usage
/// named**, which the privileged run reads for itself. After the program every argument is one of those
/// switches — with one value where that switch takes one — or the one device being written; a switch the
/// usage never named, a switch without the value it takes, a value spelled as a switch, and no device or a
/// second one are each refused before the tool exists (README: *Formatting a volume*).
pub fn guard(command: &[String], rows: &[Row]) -> Result<(), String> {
    let program = command.first().map(String::as_str).unwrap_or_default();
    let mut devices = 0;
    let mut at = 1;
    while at < command.len() {
        let argument = command[at].as_str();
        if !argument.starts_with('-') || argument == "-" {
            devices += 1;
            if devices > 1 { return Err(format!("{program} was started with more than one device to write.")); }
            if argument.is_empty() || argument.chars().any(char::is_control) { return Err(format!("{argument:?} is no device name.")); }
            at += 1;
            continue;
        }
        let Some(row) = rows.iter().find(|row| row.names(argument)) else { return Err(format!("{argument:?} is not a switch {program}'s own usage named.")); };
        if !row.takes_value { at += 1; continue; }
        let Some(value) = command.get(at + 1) else { return Err(format!("{argument} takes a value its usage names, and nothing stands after it.")); };
        if value.is_empty() || value.starts_with('-') || value.chars().any(char::is_control) { return Err(format!("the value after {argument} is not one: {value:?}.")); }
        at += 2;
    }
    if devices == 0 { return Err(format!("{program} was started without a device to write.")); }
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

/// The answer of one tool: its usage text, `--help` first and `-h` for a tool that answers only
/// that. Never asked of an `mkfs` on this machine — recorded as such (docs\WINDOWS.md) — and started through
/// the reading funnel like every other read: no window, and it ends with this instance.
pub fn usage(program: &str) -> Option<String> {
    let asked = |flag: &str| crate::vcs::run::ask(program, std::path::Path::new("."), &[flag]).text;
    for flag in ["--help", "-h"] {
        let text = asked(flag);
        if !text.trim().is_empty() { return Some(text); }
    }
    None
}

fn path_value() -> Option<std::ffi::OsString> { std::env::var_os("PATH") }

/// The tool that would write this file system, and whether this machine actually has it. Where it has none,
/// the file system leaves the offer instead of meeting a refusal at the moment the format would run.
pub fn present(fs: FileSystem) -> bool {
    super::act::mkfs_program(fs).is_some_and(|program| holds(&search_path(path_value().as_ref()), program))
}

/// The file systems whose tool this machine actually has — the offer over there, which takes ReFS out
/// because no program of that name is named for it at all.
pub fn file_systems() -> Vec<FileSystem> {
    FileSystem::all().iter().copied().filter(|fs| present(*fs)).collect()
}

/// The rows this machine's tool names for this file system: `None` where no tool stands, and `Some` of the
/// parsed switches otherwise — an empty `Some` when the tool answers no usage this window can read, which is
/// told in the README's words beside the rows. Read once per file system: it is a read of the machine, and
/// the same read answers the privileged guard, which does not trust this instance's copy.
pub fn rows(fs: FileSystem) -> Option<Vec<Row>> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<FileSystem, Option<Vec<Row>>>>> = std::sync::OnceLock::new();
    let map = CACHE.get_or_init(std::sync::Mutex::default);
    if let Some(held) = map.lock().ok().and_then(|held| held.get(&fs).cloned()) { return held; }
    let program = super::act::mkfs_program(fs)?;
    let answer = present(fs).then(|| usage(program).map(|text| parse(&text)).unwrap_or_default());
    if let Ok(mut map) = map.lock() { map.insert(fs, answer.clone()); }
    answer
}

/// The command of one format over there: the program, the switches this row-table has for that file system
/// **and that the tool's own usage named**, and the one device at the end. A bare flag is asked by its tick;
/// a flag that asks the opposite of its row (`mkfs.fat -c` = full, not quick) is asked by the row's absence —
/// the tick standing for quick is the tool's own default, so nothing is passed while it stands. A value
/// switch is never built: no unit has been read from a tool over there, and the row cannot stand (README:
/// *Formatting a volume*).
pub fn build(program: &str, fs: FileSystem, device: &str, rows: &[Row], chosen: &[(FormatOption, super::Value)]) -> Result<Vec<String>, String> {
    let mut arguments = vec![program.to_string()];
    for option in FormatOption::all() {
        if matches!(option, FormatOption::VolumeName | FormatOption::DeviceIcon) { continue; }
        let Some((flag, _)) = alias(*option, fs) else { continue };
        if aliased(rows, *option, fs).is_none() { continue; }
        let asked = chosen.iter().any(|(held, value)| *held == *option && *value == super::Value::On);
        let wants_flag = match alias(*option, fs) {
            Some((_, false)) => asked,
            Some((_, true)) => !asked,
            None => false,
        };
        if wants_flag { arguments.push(flag.to_string()); }
    }
    // FAT32 is a size of FAT, and mkfs.vfat — the same program as mkfs.fat — otherwise picks the size by the
    // volume's (FAT12 or FAT16 on a small one): the choice is passed through the -F its own usage names, or
    // the format is refused instead of writing a file system that was not asked for.
    if fs == FileSystem::Fat32 {
        if !rows.iter().any(|row| row.names("-F") && row.takes_value) {
            return Err(format!("{program}'s own usage names no -F, so it cannot be asked for FAT32 rather than the FAT size it picks itself."));
        }
        arguments.extend(["-F".to_string(), "32".to_string()]);
    }
    arguments.push(device.to_string());
    Ok(arguments)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fsformat::Value;
    use FormatOption::*;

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

    #[test]
    fn a_usage_that_answers_nothing_readable_names_no_switch_at_all() {
        assert_eq!(parse(""), Vec::new(), "no words name nothing");
        assert_eq!(parse("Some banner.\nAnother line, no dash in front.\n"), Vec::new(), "prose is no usage");
        assert_eq!(parse("mkfs.whatever --help\n"), Vec::new(), "a usage that only explains itself hands no choice");
        // Malformed and adversarial shapes degrade to no rows, never to a row of their own invention.
        assert_eq!(parse("-\n--\n-\n\n   -x-\t-\t-\n-h -? --help --usage\n"), Vec::new());
        assert_eq!(parse("--—broken -x\n").iter().filter(|row| row.spellings.iter().any(|s| s.starts_with("--—"))).count(), 0);
    }

    /// The aliases are this module's own knowledge of what a flag means per file system — recorded, never
    /// measured — and a row stands over there only where the tool's own parse names its flag. `mkfs.fat -s`
    /// counts sectors and `mkfs.ntfs -s` whole clusters, so no alias ever names a `-s` row: a value switch
    /// has no row here until a unit has been read from a tool that answered.
    #[test]
    fn a_row_stands_over_there_only_where_the_tool_itself_names_its_flag() {
        let fat = parse(FAT);
        let ntfs = parse(NTFS);
        let exfat = parse(EXFAT);
        assert_eq!(aliased(&fat, Quick, FileSystem::Fat), Some("-c"), "mkfs.fat's own -c line answers the full/quick row, inverted");
        assert_eq!(aliased(&ntfs, Quick, FileSystem::Ntfs), Some("-Q"));
        assert_eq!(aliased(&exfat, Quick, FileSystem::ExFat), Some("-f"));
        // The value switch stands in the parse and still names no row: the unit is the tool's own and no
        // tool has been asked over here.
        assert!(fat.iter().any(|row| row.names("-s") && row.takes_value), "mkfs.fat itself names -s");
        assert_eq!(aliased(&fat, AllocationUnit, FileSystem::Fat), None, "no -s row until a unit stands behind it");
        assert_eq!(aliased(&ntfs, Encryption, FileSystem::Ntfs), None, "the encryption mark stays this machine's own tool's work");
        assert_eq!(aliased(&fat, Compression, FileSystem::Fat), None, "no mkfs names a compression switch for this row");
        // A tool that answers nothing readable leaves every row out, and a tool missing entirely is answered
        // by the caller with no tool at all — nothing here invents a switch either way.
        assert_eq!(aliased(&parse("junk"), Quick, FileSystem::Fat), None);
    }

    #[test]
    fn the_guard_over_there_only_obeys_the_switches_that_tool_s_usage_named() {
        let ntfs = parse(NTFS);
        assert!(guard(&["mkfs.ntfs".into(), "-Q".into(), "/dev/sdb1".into()], &ntfs).is_ok());
        assert!(guard(&["mkfs.ntfs".into(), "--quick".into(), "--force".into(), "/dev/sdb1".into()], &ntfs).is_ok(), "either spelling of a named line obeys, and a bare switch takes no value");
        assert!(guard(&["mkfs.ntfs".into(), "-Z".into(), "/dev/sdb1".into()], &ntfs).is_err(), "a switch the usage never named");
        // The value switches are judged exactly as the text spells them: mkfs.fat's `-b OFFSET` names its
        // value and is held to it; mkfs.ntfs's `-s` line names no placeholder, so this parse reads it bare —
        // a reading that follows the tool, not the other tool's habit with the same letters.
        let fat = parse(FAT);
        assert!(guard(&["mkfs.fat".into(), "-b".into(), "2048".into(), "/dev/sdb1".into()], &fat).is_ok(), "a value switch of the tool's own takes one value");
        assert!(guard(&["mkfs.fat".into(), "-b".into(), "/dev/sdb1".into()], &fat).is_err(), "-b names OFFSET and nothing stands after it");
        assert!(guard(&["mkfs.fat".into(), "-b".into(), "-c".into(), "/dev/sdb1".into()], &fat).is_err(), "the value is never another switch");
        assert!(guard(&["mkfs.ntfs".into(), "-s".into(), "/dev/sdb1".into()], &ntfs).is_ok(), "this text spells -s without a placeholder, so it stands as a bare switch here");
        assert!(guard(&["mkfs.ntfs".into(), "-Q".into()], &ntfs).is_err(), "no device, no format");
        assert!(guard(&["mkfs.ntfs".into(), "/dev/sdb1".into(), "/dev/sdc1".into()], &ntfs).is_err(), "one device, and not two");
        assert!(guard(&["mkfs.ntfs".into(), "-Q".into(), "/dev/sdb\u{7}1".into()], &ntfs).is_err(), "a control character is no device name");
        assert!(guard(&["mkfs.ntfs".into(), "-Q".into(), "/dev/sdb1".into()], &[]).is_err(), "a tool whose usage read nothing obeys no switch at all");
        assert!(guard(&["mkfs.ntfs".into(), "/dev/sdb1".into()], &[]).is_ok(), "the bare command of an unreadable tool is still the bare command");
    }

    /// The command over there in full: the program first, then the flags the row stands on and the usage
    /// named, then the one device. A row that asks its flag for the **off** state is carried by absence —
    /// the tick standing for quick is the tool's own default — while the plain `-Q` row is carried by the
    /// tick standing at all. Nothing outside the usage-named set is ever built, chosen or not.
    #[test]
    fn the_command_there_is_the_program_the_flags_its_usage_named_and_the_device() {
        let (fat, ntfs, exfat) = (parse(FAT), parse(NTFS), parse(EXFAT));
        assert_eq!(build("mkfs.ntfs", FileSystem::Ntfs, "/dev/sdb1", &ntfs, &[(Quick, Value::On)]).unwrap(), ["mkfs.ntfs", "-Q", "/dev/sdb1"]);
        assert_eq!(build("mkfs.ntfs", FileSystem::Ntfs, "/dev/sdb1", &ntfs, &[]).unwrap(), ["mkfs.ntfs", "/dev/sdb1"], "an unasked quick is no -Q");
        assert_eq!(build("mkfs.fat", FileSystem::Fat, "/dev/sdb1", &fat, &[(Quick, Value::On)]).unwrap(), ["mkfs.fat", "/dev/sdb1"], "quick needs nothing of mkfs.fat — it is that tool's own default");
        let fat32 = build("mkfs.vfat", FileSystem::Fat32, "/dev/sdb1", &fat, &[(Quick, Value::On)]).unwrap();
        assert_eq!(fat32, ["mkfs.vfat", "-F", "32", "/dev/sdb1"], "FAT32 is asked for, never left to the size the tool would pick");
        assert!(guard(&fat32, &fat).is_ok(), "the -F the usage names passes the guard with its value");
        assert!(build("mkfs.vfat", FileSystem::Fat32, "/dev/sdb1", &[], &[]).is_err(), "a usage that names no -F cannot be asked for FAT32");
        assert_eq!(build("mkfs.fat", FileSystem::Fat, "/dev/sdb1", &fat, &[]).unwrap(), ["mkfs.fat", "-c", "/dev/sdb1"], "a quick nobody left standing asks the bad-cluster check");
        assert_eq!(build("mkfs.exfat", FileSystem::ExFat, "/dev/sdb1", &exfat, &[(Quick, Value::On)]).unwrap(), ["mkfs.exfat", "/dev/sdb1"]);
        assert_eq!(build("mkfs.fat", FileSystem::Fat, "/dev/sdb1", &[], &[(Quick, Value::On)]).unwrap(), ["mkfs.fat", "/dev/sdb1"], "a usage that named nothing carries no flag of this table");
        // Every built command passes the guard built from the same rows — the builder and the gate read one table.
        for (program, fs, rows) in [("mkfs.fat", FileSystem::Fat, &fat), ("mkfs.ntfs", FileSystem::Ntfs, &ntfs), ("mkfs.exfat", FileSystem::ExFat, &exfat)] {
            let command = build(program, fs, "/dev/sdb1", rows, &[(Quick, Value::On)]).unwrap();
            assert!(guard(&command, rows).is_ok(), "{command:?}");
            let plain = build(program, fs, "/dev/sdb1", rows, &[]).unwrap();
            assert!(guard(&plain, rows).is_ok(), "{plain:?}");
        }
    }

    #[test]
    fn every_alias_this_table_names_is_a_switch_its_tool_explains_as_a_bare_one() {
        for (option, fs) in [(Quick, FileSystem::Ntfs), (Quick, FileSystem::Fat), (Quick, FileSystem::Fat32), (Quick, FileSystem::ExFat)] {
            let (flag, inverted) = alias(option, fs).unwrap_or_else(|| panic!("{option:?} of {fs:?} has no alias to check"));
            assert!(flag.starts_with('-') && !flag.contains('='), "{flag} is one bare switch");
            assert_eq!(alias(Encryption, fs).is_some(), false, "no fs has an encryption alias over there");
            let _ = inverted;
        }
        assert_eq!(alias(VolumeName, FileSystem::Ntfs), None, "the name is carried by the act, never by a mkfs switch");
        assert_eq!(alias(DeviceIcon, FileSystem::Ntfs), None, "the icon arrives with the files that carry it");
        for fs in FileSystem::all() {
            assert_eq!(alias(AllocationUnit, *fs), None, "no unit has been read from a tool over there, so no value row stands there");
            assert_eq!(alias(Overwrite, *fs), None, "the pass count is this machine's tool's switch alone");
        }
    }
}
