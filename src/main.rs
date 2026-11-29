// Linked as a windowed program: starting this file — double-click, Start Menu entry, or the
// single-file launcher — opens failBrauwser's window and nothing else, no console. Started from
// a terminal it still answers there. Everything console-shaped it starts goes through
// `win::console::no_window`, which has no console of its own to share with them.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod ui;

const HELP: &str = "\
Usage: failbrauwser [OPTION…] [FOLDER|ARCHIVE…]

Opens a window for each location (or your home folder). A running failBrauwser
opens the window instead of starting again.

Options:
  -d, --daemon    start in the background without a window (for autostart)
  -q, --quit      quit the running instance, including a background one; it
                  writes down its windows first, and its running copy jobs
                  keep their journals
      --resume    open the windows the copies closed by --quit wrote down,
                  and go on with the copy jobs they left (updates use it)
  -h, --help      show this help
  -V, --version   show the version
";

fn main() -> gtk::glib::ExitCode {
    // Before anything is started: the streams this program was given stay its own, so no tool it
    // runs holds a second copy of them (win\console.rs).
    #[cfg(windows)]
    failbrauwser::win::console::keep_our_handles_from_children();
    // Windows keeps autostart in the per-user Run key (Linux ships an XDG autostart file);
    // managed from here so no installer magic is needed, and answered without opening GTK.
    #[cfg(windows)]
    if let Some(on) = match std::env::args().nth(1).unwrap_or_default().as_str() {
        "--autostart-on" => Some(true),
        "--autostart-off" => Some(false),
        _ => None,
    } {
        let outcome = if on {
            let exe = std::env::current_exe().map(|p| format!("\"{}\" --daemon", p.display())).map_err(std::io::Error::other);
            match exe {
                Ok(cmd) => failbrauwser::win::reg::set_autostart(&cmd),
                Err(e) => Err(e),
            }
        } else {
            failbrauwser::win::reg::clear_autostart()
        };
        let ok = match outcome {
            Ok(()) => {
                println!("{}", if on { "failBrauwser will start when you sign in." } else { "Autostart removed." });
                true
            }
            Err(e) => {
                eprintln!("Cannot change autostart: {e}");
                false
            }
        };
        return if ok { gtk::glib::ExitCode::SUCCESS } else { gtk::glib::ExitCode::FAILURE };
    }
    // Backup Mode and Volume Mountpoints, as the administrator through pkexec (links/helper.rs).
    let os: Vec<std::ffi::OsString> = std::env::args_os().collect();
    if os.get(1).is_some_and(|a| a == failbrauwser::links::helper::ARG) {
        std::process::exit(failbrauwser::links::helper::main(&os[2..]));
    }
    // Opens the LVM volumes of an encrypted drive, as root through pkexec (see lvm.rs).
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("--lvm") {
        std::process::exit(failbrauwser::lvm::helper_main(&args[2..]));
    }
    // Opens a drive as the administrator and hands the open file back to the window, which reads
    // it without mounting it (blockdev/open.rs).
    if args.get(1).map(String::as_str) == Some(failbrauwser::blockdev::open::ARG) {
        std::process::exit(failbrauwser::blockdev::open::main(&args[2..]));
    }
    // A volume's name, its format, or the four files of its device icon, as the administrator
    // (fsformat::act): this same file started again through the shell's `runas` verb, and told by --outcome
    // which file to write its answer into. No window, no settings and no reading client belongs to that run
    // (docs\WINDOWS.md), and the flags it answers are exactly the ones the act module names.
    if failbrauwser::fsformat::act::is_act(args.get(1).map(String::as_str)) {
        std::process::exit(failbrauwser::fsformat::act::execute(&args[1..]));
    }
    // Started by git or ssh to ask for a password while a Git command of ours runs.
    if let Some(code) = ui::vcs::askpass::main_if_asked() {
        std::process::exit(code);
    }
    // Answered without GTK or D-Bus: never opens a window.
    for a in std::env::args().skip(1) {
        match a.as_str() {
            "-h" | "--help" => {
                print!("{HELP}");
                #[cfg(windows)]
                print!("  --autostart-on / --autostart-off\n                  start failBrauwser at sign-in, or stop it (HKCU Run key)\n");
                return gtk::glib::ExitCode::SUCCESS;
            }
            "-V" | "--version" => {
                println!("failbrauwser {}", env!("CARGO_PKG_VERSION"));
                return gtk::glib::ExitCode::SUCCESS;
            }
            _ => {}
        }
    }
    #[cfg(unix)]
    raise_open_file_limit();
    let mut code = ui::app::run();
    if std::env::args().skip(1).any(|a| a == "--quit" || a == "-q") && !wait_for_closing_copies() {
        code = gtk::glib::ExitCode::from(3);
    }
    // A client of a read that was still in flight when this run ended must not keep running behind
    // it: an invisible tool at no CPU, holding a pipe nobody reads (docs\TOOL-STARTS.md).
    failbrauwser::vcs::run::end_our_clients();
    code
}

/// After `--quit`: waits, bounded, for every copy that wrote down its windows to end, and says
/// in the terminal how many closed (README: *Updating with more than one copy open*). A copy
/// still running then is named by its process id and left running: nothing here ends a
/// process. `false` when one stayed, which an installer takes as "replace nothing".
fn wait_for_closing_copies() -> bool {
    use failbrauwser::osprim::process_runs;
    let own = std::process::id();
    let closing: Vec<u32> = failbrauwser::state::record_owners(&failbrauwser::state::sessions_dir()).into_iter().filter(|p| *p != own && process_runs(*p)).collect();
    let until = std::time::Instant::now() + ui::resume::CLOSE_WAIT;
    while closing.iter().any(|p| process_runs(*p)) && std::time::Instant::now() < until {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let open: Vec<u32> = closing.iter().copied().filter(|p| process_runs(*p)).collect();
    match closing.len() - open.len() {
        0 => {}
        1 => println!("failbrauwser: closed 1 running copy"),
        n => println!("failbrauwser: closed {n} running copies"),
    }
    for pid in &open {
        eprintln!("failbrauwser: the copy with process id {pid} did not close within {} seconds and was left running", ui::resume::CLOSE_WAIT.as_secs());
    }
    open.is_empty()
}

/// Lifts the soft limit on open files (often 1024) to the hard limit: GLib aborts the whole
/// process when it finds no free descriptor, which must not end a long-running instance.
/// Windows grows its handle table on demand, so it has no such limit to lift.
#[cfg(unix)]
fn raise_open_file_limit() {
    let mut l = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    unsafe {
        if libc::getrlimit(libc::RLIMIT_NOFILE, &mut l) == 0 && l.rlim_cur < l.rlim_max {
            l.rlim_cur = l.rlim_max;
            libc::setrlimit(libc::RLIMIT_NOFILE, &l);
        }
    }
}
