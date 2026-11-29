//! The side panel: shortcuts (Drives, Home, Desktop, Trash, the user's folders and the
//! mounted volumes, arranged by the user; see [`failbrauwser::shortcuts`]), the connected
//! drives and phones with their fill levels, and a folder tree.
//!
//! Right-click an entry to rename, move, hide or remove it; drag entries to reorder them and
//! drop folders onto the list to add them. Every window shows the same entries.

use super::desktoplink;
use super::util;
use super::window::Window;
use failbrauwser::config::TreeRoot;
use failbrauwser::devices::DeviceKind;
use failbrauwser::drives::{Usage, Volume};
use failbrauwser::fs::format::human_size;
use failbrauwser::location::Location;
use failbrauwser::shortcuts::{Kind, Shortcuts};
use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};

const T_ICON: u32 = 0;
const T_NAME: u32 = 1;
const T_PATH: u32 = 2;
/// Children have been read (a placeholder child is shown until then).
const T_LOADED: u32 = 3;

/// What a shortcut row stands for.
#[derive(Clone)]
enum Target {
    Place(Location),
    Mount(gio::Mount),
    /// A pinned network share, mounted when opened (`smb://nas/Music`).
    Share(String),
}

struct RowInfo {
    /// Index in the shortcut list (a mount row: the "Mounted volumes" entry's index).
    index: usize,
    target: Target,
    label: String,
}

pub struct Sidebar {
    /// The shortcuts. Rows are marked by hand while their place is shown: a selectable list
    /// would select its row as soon as it gets the keyboard focus.
    list: gtk::ListBox,
    rows: RefCell<Vec<RowInfo>>,
    /// The drives holding the user's files (see [`failbrauwser::drives::user_volumes`]), one
    /// row each, below the shortcuts.
    drives: gtk::ListBox,
    drives_line: gtk::Separator,
    /// Shortcuts and drives, above the tree.
    column: gtk::Box,
    drive_rows: RefCell<Vec<(Volume, Option<Usage>)>>,
    /// Every volume, also those not shown (ejecting a drive unmounts all of it).
    all_volumes: RefCell<Vec<Volume>>,
    /// The newest drive reading: an older one that answers late is not shown.
    drives_generation: std::cell::Cell<u64>,
    tree: gtk::TreeView,
    store: gtk::TreeStore,
    tree_box: gtk::ScrolledWindow,
    split: gtk::Paned,
    window: Weak<Window>,
    root: RefCell<Option<PathBuf>>,
    /// Ignore selection changes we cause ourselves while revealing the current folder.
    syncing: std::cell::Cell<bool>,
    /// The reading of each folder's subfolders that is still filling its node, by the folder: a
    /// newer reading of the same folder takes over and runs what the older one was to run after.
    loads: RefCell<std::collections::HashMap<String, Load>>,
    load_tickets: std::cell::Cell<u64>,
}

/// A reading of a node's subfolders that is still filling it, and what runs once it is filled.
struct Load {
    ticket: u64,
    then: Vec<Box<dyn FnOnce(&Sidebar)>>,
}

thread_local! {
    static SIDEBARS: RefCell<Vec<(Weak<Window>, Rc<Sidebar>)>> = const { RefCell::new(Vec::new()) };
    static SHORTCUTS: RefCell<Option<Shortcuts>> = const { RefCell::new(None) };
    static MONITOR: RefCell<Option<gio::VolumeMonitor>> = const { RefCell::new(None) };
}

/// Marks a shortcut row being dragged within the list.
const ROW_TARGET: &str = "application/x-failbrauwser-shortcut";
const URI_LIST: &str = "text/uri-list";

fn shortcuts() -> Shortcuts {
    SHORTCUTS.with(|s| s.borrow_mut().get_or_insert_with(Shortcuts::load).clone())
}

/// Pins a network place (a shared folder `smb://…` or a computer `network:///…`) to the
/// side panel, below the Network entry.
pub fn pin(uri: &str) {
    edit_shortcuts(|s| {
        s.add_remote(uri);
    });
}

/// Changes the shortcuts, saves them and shows the change in every window.
fn edit_shortcuts(f: impl FnOnce(&mut Shortcuts)) {
    let mut sc = shortcuts();
    f(&mut sc);
    if let Err(e) = sc.save() {
        eprintln!("failbrauwser: cannot save the side panel entries: {e}");
    }
    SHORTCUTS.with(|s| *s.borrow_mut() = Some(sc));
    rebuild_all();
}

fn rebuild_all() {
    let all: Vec<Rc<Sidebar>> = SIDEBARS.with(|s| s.borrow().iter().map(|(_, sb)| sb.clone()).collect());
    for sb in all {
        sb.rebuild();
    }
}

/// Mounts and unmounts show up in every panel.
fn watch_mounts() {
    MONITOR.with(|m| {
        if m.borrow().is_some() {
            return;
        }
        let mon = gio::VolumeMonitor::get();
        mon.connect_mount_added(|_, _| rebuild_all());
        mon.connect_mount_removed(|_, _| rebuild_all());
        mon.connect_mount_changed(|_, _| rebuild_all());
        *m.borrow_mut() = Some(mon);
    });
}

/// Mounts worth a row: not hidden behind another one, not the system's own file systems,
/// and not in the drive list (drives and phones, or mounted on one of `drive_mounts`).
fn visible_mounts(drive_mounts: &[PathBuf]) -> Vec<gio::Mount> {
    let in_drive_list = |m: &gio::Mount| {
        let block = m.volume().and_then(|v| v.identifier("unix-device")).is_some_and(|d| d.starts_with("/dev/") && !d.starts_with("/dev/bus/"));
        block || DeviceKind::of_uri(&m.root().uri()).is_some() || m.root().path().is_some_and(|p| drive_mounts.contains(&p))
    };
    gio::VolumeMonitor::get().mounts().into_iter().filter(|m| !m.is_shadowed() && !in_drive_list(m)).collect()
}

fn themed(names: &[&str]) -> gio::Icon {
    gio::ThemedIcon::from_names(names).upcast()
}

fn place_icon(kind: &Kind) -> gio::Icon {
    match kind {
        Kind::Drives => themed(&["drive-harddisk-symbolic", "drive-harddisk"]),
        Kind::Home => themed(&["user-home-symbolic", "user-home"]),
        Kind::Desktop => themed(&["user-desktop-symbolic", "user-desktop"]),
        Kind::Trash => themed(&["user-trash-symbolic", "user-trash"]),
        Kind::Mounts => themed(&["drive-removable-media-symbolic", "drive-removable-media"]),
        Kind::Network => themed(&["network-workgroup-symbolic", "network-workgroup"]),
        Kind::Remote(uri) if uri.starts_with(failbrauwser::location::NETWORK_URI) => themed(&["network-server-symbolic", "network-server"]),
        Kind::Remote(_) => themed(&["folder-remote-symbolic", "folder-remote"]),
        Kind::Dir(p) => util::place_icon(p),
    }
}

/// What a click on an entry opens.
fn place_target(kind: &Kind) -> Target {
    match kind {
        Kind::Remote(uri) => match Location::parse(uri, |_| false) {
            Some(l) => Target::Place(l),
            None => Target::Share(uri.clone()),
        },
        k => Target::Place(place_location(k)),
    }
}

fn place_location(kind: &Kind) -> Location {
    match kind {
        Kind::Drives => Location::Drives,
        Kind::Home => Location::home(),
        Kind::Desktop => Location::Dir(glib::user_special_dir(glib::UserDirectory::Desktop).unwrap_or_else(|| glib::home_dir().join("Desktop"))),
        Kind::Trash => Location::Trash,
        Kind::Mounts => Location::Drives,
        Kind::Network => Location::Network(String::new()),
        Kind::Remote(uri) => Location::parse(uri, |_| false).unwrap_or(Location::Network(String::new())),
        Kind::Dir(p) => Location::Dir(p.clone()),
    }
}

/// Adds the folders among `dirs` at shortcut index `at`; whether any was a folder.
fn add_dirs(dirs: Vec<PathBuf>, at: usize) -> bool {
    let dirs: Vec<PathBuf> = dirs.into_iter().filter(|p| p.is_dir()).collect();
    if dirs.is_empty() {
        return false;
    }
    edit_shortcuts(|s| {
        let mut at = at;
        for d in dirs {
            at = s.add_dir(d, Some(at)) + 1;
        }
    });
    true
}

/// A drive row: icon, name, where it is mounted and a bar showing how full it is.
fn drive_row(v: &Volume, usage: Option<&Usage>) -> gtk::ListBoxRow {
    let row = gtk::ListBoxRow::new();
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    let image = super::icons::volume_image(v, gtk::IconSize::LargeToolbar);
    image.style_context().add_class("sidebar-icon");
    image.set_valign(gtk::Align::Center);
    let lines = gtk::Box::new(gtk::Orientation::Vertical, 1);
    lines.set_valign(gtk::Align::Center);
    let title = gtk::Label::new(Some(&v.title()));
    title.set_xalign(0.0);
    title.set_ellipsize(gtk::pango::EllipsizeMode::End);
    title.style_context().add_class("sidebar-label");
    let place = gtk::Label::new(Some(&drive_place(v)));
    place.set_xalign(0.0);
    place.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    place.style_context().add_class("dim-label");
    place.style_context().add_class("fb-drive-place");
    lines.pack_start(&title, false, false, 0);
    lines.pack_start(&place, false, false, 0);
    let mut tip = vec![v.title()];
    if let Some(u) = usage {
        let bar = gtk::LevelBar::for_interval(0.0, 1.0);
        // Theme colors: normal up to 90 % full, the warning color beyond (as on the Drives page).
        bar.remove_offset_value(Some(gtk::LEVEL_BAR_OFFSET_LOW));
        bar.remove_offset_value(Some(gtk::LEVEL_BAR_OFFSET_HIGH));
        bar.remove_offset_value(Some(gtk::LEVEL_BAR_OFFSET_FULL));
        bar.add_offset_value(gtk::LEVEL_BAR_OFFSET_HIGH, 0.9);
        bar.add_offset_value(gtk::LEVEL_BAR_OFFSET_LOW, 1.0);
        bar.set_value(u.fraction());
        lines.pack_start(&bar, false, false, 0);
        tip.push(format!("{} free of {} ({:.0} % used)", human_size(u.free), human_size(u.total), u.fraction() * 100.0));
    }
    if let Some(m) = v.mount_point().filter(|_| !v.is_device()) {
        tip.push(m.display().to_string());
    }
    content.pack_start(&image, false, false, 0);
    content.pack_start(&lines, true, true, 0);
    row.add(&content);
    row.set_tooltip_text(Some(&tip.join("\n")));
    row.set_sensitive(!super::drives::is_busy(v));
    row
}

/// The line under a drive's name: where it is mounted (`~/…` for the home folder), a
/// phone's storage, or why there are no files to show.
fn drive_place(v: &Volume) -> String {
    if super::drives::no_storage(v) {
        return "Locked — unlock the phone".into();
    }
    if v.is_device() {
        return match (v.mount_point(), v.label.is_empty()) {
            (None, _) => "Connected".into(),
            (Some(_), true) => failbrauwser::drives::drive_kind(v),
            (Some(_), false) => v.label.clone(),
        };
    }
    match v.mount_point() {
        Some(m) => {
            let home = glib::home_dir();
            match m.strip_prefix(&home) {
                Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
                Ok(rest) => format!("~/{}", rest.display()),
                Err(_) => m.display().to_string(),
            }
        }
        None if v.is_locked() => "Encrypted — click to unlock".into(),
        None if v.lvm_closed() => "Encrypted, unlocked — click to open".into(),
        None if failbrauwser::blockdev::opens_unmounted(v) => failbrauwser::blockdev::UNKNOWN_HINT.into(),
        None if v.mountable => "Not mounted — click to mount".into(),
        None => "Not mounted".into(),
    }
}

fn make_row(icon: &gio::Icon, label: &str, tooltip: &str) -> gtk::ListBoxRow {
    let row = gtk::ListBoxRow::new();
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    let image = gtk::Image::from_gicon(icon, gtk::IconSize::Menu);
    image.style_context().add_class("sidebar-icon");
    let text = gtk::Label::new(Some(label));
    text.set_xalign(0.0);
    text.set_ellipsize(gtk::pango::EllipsizeMode::End);
    text.style_context().add_class("sidebar-label");
    content.pack_start(&image, false, false, 0);
    content.pack_start(&text, true, true, 0);
    row.add(&content);
    if !tooltip.is_empty() {
        row.set_tooltip_text(Some(tooltip));
    }
    row
}

/// The sidebar belonging to a window.
pub fn for_window(w: &Window) -> Option<Rc<Sidebar>> {
    SIDEBARS.with(|s| {
        let mut s = s.borrow_mut();
        s.retain(|(w, _)| w.strong_count() > 0);
        s.iter().find(|(x, _)| x.upgrade().is_some_and(|x| std::ptr::eq(&*x, w))).map(|(_, sb)| sb.clone())
    })
}

pub fn attach(w: &Rc<Window>) {
    let store = gtk::TreeStore::new(&[gio::Icon::static_type(), glib::Type::STRING, glib::Type::STRING, glib::Type::BOOL]);
    let tree = gtk::TreeView::with_model(&store);
    tree.set_headers_visible(false);
    tree.set_enable_search(true);
    tree.set_search_column(T_NAME as i32);
    tree.set_show_expanders(true);
    tree.set_level_indentation(0);
    let col = gtk::TreeViewColumn::new();
    let pix = gtk::CellRendererPixbuf::new();
    let text = gtk::CellRendererText::new();
    text.set_ellipsize(gtk::pango::EllipsizeMode::End);
    TreeViewColumnExt::pack_start(&col, &pix, false);
    TreeViewColumnExt::add_attribute(&col, &pix, "gicon", T_ICON as i32);
    TreeViewColumnExt::pack_start(&col, &text, true);
    TreeViewColumnExt::add_attribute(&col, &text, "text", T_NAME as i32);
    tree.append_column(&col);
    let tree_box = gtk::ScrolledWindow::new(gtk::Adjustment::NONE, gtk::Adjustment::NONE);
    tree_box.set_policy(gtk::PolicyType::Automatic, gtk::PolicyType::Automatic);
    tree_box.add(&tree);

    let list = gtk::ListBox::new();
    list.style_context().add_class("sidebar");
    list.style_context().add_class("fb-shortcuts");
    list.set_selection_mode(gtk::SelectionMode::None);
    list.set_activate_on_single_click(true);
    let drives = gtk::ListBox::new();
    drives.style_context().add_class("sidebar");
    drives.style_context().add_class("fb-drives");
    drives.set_selection_mode(gtk::SelectionMode::None);
    drives.set_activate_on_single_click(true);
    let drives_line = gtk::Separator::new(gtk::Orientation::Horizontal);
    drives_line.style_context().add_class("fb-drives-line");
    drives_line.set_no_show_all(true);
    let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
    column.style_context().add_class("sidebar");
    column.pack_start(&list, false, false, 0);
    column.pack_start(&drives_line, false, false, 0);
    column.pack_start(&drives, false, false, 0);
    let top = gtk::ScrolledWindow::new(gtk::Adjustment::NONE, gtk::Adjustment::NONE);
    top.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    top.add(&column);
    top.style_context().add_class("sidebar");

    let split = gtk::Paned::new(gtk::Orientation::Vertical);
    split.pack1(&top, true, false);
    split.pack2(&tree_box, true, false);
    split.set_position(w.app.settings.borrow().sidebar_split);
    w.side.pack_start(&split, true, true, 0);
    w.side.show_all();

    let sb = Rc::new(Sidebar {
        list,
        rows: RefCell::new(Vec::new()),
        drives,
        drives_line,
        column,
        drive_rows: RefCell::new(Vec::new()),
        all_volumes: RefCell::new(Vec::new()),
        drives_generation: std::cell::Cell::new(0),
        tree,
        store,
        tree_box,
        split,
        window: Rc::downgrade(w),
        root: RefCell::new(None),
        syncing: std::cell::Cell::new(false),
        loads: RefCell::new(std::collections::HashMap::new()),
        load_tickets: std::cell::Cell::new(0),
    });
    sb.connect();
    SIDEBARS.with(|s| s.borrow_mut().push((Rc::downgrade(w), sb.clone())));
    watch_mounts();
    sb.rebuild();
    sb.apply_settings();
    sb.refresh_drives();
    let weak = Rc::downgrade(&sb);
    super::drives::connect_changed(move || match weak.upgrade() {
        Some(sb) => {
            sb.refresh_drives();
            true
        }
        None => false,
    });
    // Fill levels change as files are written.
    let weak = Rc::downgrade(&sb);
    glib::timeout_add_seconds_local(30, move || match weak.upgrade() {
        Some(sb) => {
            sb.refresh_drives();
            glib::ControlFlow::Continue
        }
        None => glib::ControlFlow::Break,
    });
    let weak = Rc::downgrade(&sb);
    w.connect_location_changed(move |_| {
        if let Some(sb) = weak.upgrade() {
            sb.location_changed();
        }
    });
}

impl Sidebar {
    /// Activates the Drives entry as a click would (tests).
    pub fn click_drives(&self) {
        if let Some(r) = self.row_showing(&Location::Drives) {
            r.activate();
        }
    }

    pub fn drives_selected(&self) -> bool {
        self.row_showing(&Location::Drives).is_some_and(|r| r.state_flags().contains(gtk::StateFlags::SELECTED))
    }

    fn row_showing(&self, loc: &Location) -> Option<gtk::ListBoxRow> {
        let i = self.rows.borrow().iter().position(|r| matches!(&r.target, Target::Place(l) if l == loc))?;
        self.list.row_at_index(i as i32)
    }

    /// Fills the list from the shortcuts (and the current mounts).
    fn rebuild(&self) {
        for child in self.list.children() {
            self.list.remove(&child);
        }
        let mut rows = Vec::new();
        for (index, sc) in shortcuts().0.iter().enumerate() {
            if sc.hidden {
                continue;
            }
            if sc.kind == Kind::Mounts {
                let drive_mounts: Vec<PathBuf> = self.drive_rows.borrow().iter().flat_map(|(v, _)| v.mount_points.clone()).collect();
                for m in visible_mounts(&drive_mounts) {
                    let tip = m.root().path().map(|p| p.display().to_string()).unwrap_or_else(|| m.root().uri().to_string());
                    let row = make_row(&m.symbolic_icon(), &m.name(), &tip);
                    self.list.add(&row);
                    rows.push(RowInfo { index, label: m.name().to_string(), target: Target::Mount(m) });
                }
                continue;
            }
            let target = place_target(&sc.kind);
            let tip = match (&sc.kind, &target) {
                (Kind::Drives, _) => "All drives with their fill levels (Alt+D)".to_string(),
                (Kind::Network, _) => "The computers sharing files on your network".to_string(),
                (Kind::Trash, _) => String::new(),
                (_, Target::Share(uri)) => uri.clone(),
                (_, Target::Place(l)) => l.display(),
                (_, Target::Mount(_)) => String::new(),
            };
            let row = make_row(&place_icon(&sc.kind), &sc.label(), &tip);
            if let Kind::Dir(p) = &sc.kind {
                // Never asked on a network share here: one that hangs would hang the window.
                if !failbrauwser::ops::gvfs::is_gvfs_path(p) && !p.is_dir() {
                    // Gone (or on a drive that is not there now): still listed, dimmed.
                    row.set_opacity(0.5);
                }
            }
            self.list.add(&row);
            rows.push(RowInfo { index, label: sc.label(), target });
        }
        for row in self.list.children() {
            if let Ok(row) = row.downcast::<gtk::ListBoxRow>() {
                self.enable_row_drag(&row);
            }
        }
        *self.rows.borrow_mut() = rows;
        self.list.show_all();
        self.mark_current();
    }

    /// Marks the row of the place the window shows.
    fn mark_current(&self) {
        let Some(w) = self.window.upgrade() else { return };
        let loc = w.current_location();
        let rows = self.rows.borrow();
        for (i, info) in rows.iter().enumerate() {
            let Some(row) = self.list.row_at_index(i as i32) else { continue };
            let here = match &info.target {
                Target::Place(l) => *l == loc,
                Target::Mount(m) => m.root().path().is_some_and(|p| loc.local_path() == Some(p.as_path())),
                // A share is known by the address GVfs gives its folder.
                Target::Share(uri) => loc.local_path().filter(|p| failbrauwser::ops::gvfs::is_gvfs_path(p)).is_some_and(|p| {
                    let here = gio::File::for_path(p).uri().to_string();
                    here.trim_end_matches('/').eq_ignore_ascii_case(uri.trim_end_matches('/'))
                }),
            };
            if here {
                row.set_state_flags(gtk::StateFlags::SELECTED, false);
            } else {
                row.unset_state_flags(gtk::StateFlags::SELECTED);
            }
        }
        let dir = loc.local_path().map(Path::to_path_buf);
        for (i, (v, _)) in self.drive_rows.borrow().iter().enumerate() {
            let Some(row) = self.drives.row_at_index(i as i32) else { continue };
            if dir.is_some() && v.mount_point() == dir.as_ref() {
                row.set_state_flags(gtk::StateFlags::SELECTED, false);
            } else {
                row.unset_state_flags(gtk::StateFlags::SELECTED);
            }
        }
    }

    /// Reads the drives again (in the background) and shows those holding the user's files:
    /// this computer's at once, then again once the phones and network shares have answered.
    fn refresh_drives(self: &Rc<Self>) {
        let generation = self.drives_generation.get() + 1;
        self.drives_generation.set(generation);
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let w = weak.clone();
            let all = super::drives::gather_staged(move |quick| {
                if let Some(sb) = w.upgrade().filter(|sb| sb.drives_generation.get() == generation) {
                    sb.apply_drives(quick);
                }
            })
            .await;
            if let Some(sb) = weak.upgrade().filter(|sb| sb.drives_generation.get() == generation) {
                sb.apply_drives(all);
            }
        });
    }

    fn apply_drives(&self, all: Vec<(Volume, Option<Usage>)>) {
        let vols: Vec<Volume> = all.iter().map(|(v, _)| v.clone()).collect();
        let shown: Vec<(Volume, Option<Usage>)> = failbrauwser::drives::user_volumes(&vols, &glib::home_dir())
            .into_iter()
            .map(|v| {
                let u = all.iter().find(|(x, _)| x.device == v.device && x.label == v.label).and_then(|(_, u)| *u);
                (v, u)
            })
            .collect();
        // Nothing changed (the second reading often tells the same): the rows stay as they are.
        if *self.drive_rows.borrow() == shown && *self.all_volumes.borrow() == vols {
            return;
        }
        *self.all_volumes.borrow_mut() = vols;
        let mounts_before: Vec<PathBuf> = self.drive_rows.borrow().iter().flat_map(|(v, _)| v.mount_points.clone()).collect();
        let mounts_now: Vec<PathBuf> = shown.iter().flat_map(|(v, _)| v.mount_points.clone()).collect();
        self.show_drives(shown);
        // The mounted volumes leave out what the drive list shows.
        if mounts_before != mounts_now {
            self.rebuild();
        }
    }

    fn show_drives(&self, drives: Vec<(Volume, Option<Usage>)>) {
        for child in self.drives.children() {
            self.drives.remove(&child);
        }
        for (v, u) in &drives {
            self.drives.add(&drive_row(v, u.as_ref()));
        }
        self.drives_line.set_visible(!drives.is_empty());
        let more = drives.len() > self.drive_rows.borrow().len();
        *self.drive_rows.borrow_mut() = drives;
        self.drives.show_all();
        self.mark_current();
        if more {
            self.fit_split();
        }
    }

    /// Moves the split down so shortcuts and drives fit, when they no longer do (a drive was
    /// plugged in), leaving the tree some room. Never moves it up.
    fn fit_split(&self) {
        let (split, column, tree_box) = (self.split.clone(), self.column.clone(), self.tree_box.clone());
        glib::idle_add_local_once(move || {
            let need = column.preferred_height().1;
            let room = split.allocated_height() - if tree_box.is_visible() { 160 } else { 0 };
            if need > split.position() && room > split.position() {
                split.set_position(need.min(room));
            }
        });
    }

    fn drive_at(&self, row: &gtk::ListBoxRow) -> Option<(Volume, Option<Usage>)> {
        usize::try_from(row.index()).ok().and_then(|i| self.drive_rows.borrow().get(i).cloned())
    }

    fn open_drive(&self, v: &Volume, new_tab: bool) {
        if let Some(w) = self.window.upgrade() {
            super::drives::open_volume(&w, &w.current_pane(), v, new_tab);
        }
    }

    /// The folder of a row of the tree.
    fn tree_dir_at(&self, p: &gtk::TreePath) -> Option<PathBuf> {
        let model = self.tree.model()?;
        let path: String = model.value(&model.iter(p)?, T_PATH as i32).get().unwrap_or_default();
        (!path.is_empty()).then(|| PathBuf::from(path))
    }

    /// The right-click menu of a folder in the tree.
    fn tree_menu(self: &Rc<Self>, dir: &Path) -> gtk::Menu {
        let menu = gtk::Menu::new();
        let open = super::menuicons::item("Open in New _Tab");
        let me = Rc::downgrade(self);
        let d = dir.to_path_buf();
        open.connect_activate(move |_| {
            if let Some(sb) = me.upgrade() {
                sb.open(&Target::Place(Location::Dir(d.clone())), true);
            }
        });
        menu.append(&open);
        let link = super::menuicons::item("Create _Link on Desktop");
        let me = Rc::downgrade(self);
        let l = desktoplink::for_dir(dir, None);
        link.set_sensitive(l.is_some());
        link.connect_activate(move |_| {
            if let (Some(w), Some(l)) = (me.upgrade().and_then(|sb| sb.window.upgrade()), &l) {
                desktoplink::create(&w, std::slice::from_ref(l));
            }
        });
        menu.append(&link);
        menu.show_all();
        menu
    }

    /// The right-click menu of a drive row.
    fn drive_menu(self: &Rc<Self>, v: &Volume, usage: Option<Usage>) -> gtk::Menu {
        let menu = gtk::Menu::new();
        let add = |label: &str, f: Box<dyn Fn(&Sidebar, &Rc<Window>)>| {
            let item = super::menuicons::item(label);
            let me = Rc::downgrade(self);
            item.connect_activate(move |_| {
                if let Some(sb) = me.upgrade() {
                    if let Some(w) = sb.window.upgrade() {
                        f(&sb, &w);
                    }
                }
            });
            menu.append(&item);
        };
        let vol = v.clone();
        if super::drives::no_storage(v) {
            add("_Retry", Box::new(move |_, w| super::drives::reconnect_device(w, &w.current_pane(), &vol)));
        } else if v.mount_point().is_some() || v.is_device() || v.mountable || v.is_locked() || v.lvm_closed() || failbrauwser::blockdev::opens_unmounted(v) {
            add("_Open", Box::new(move |sb, _| sb.open_drive(&vol, false)));
            let vol = v.clone();
            add("Open in New _Tab", Box::new(move |sb, _| sb.open_drive(&vol, true)));
        }
        // A volume the system could mount opens through the readers too, when asked (README: *Drives
        // this computer cannot mount*).
        if failbrauwser::blockdev::offered(v) && !failbrauwser::blockdev::opens_unmounted(v) {
            let vol = v.clone();
            add("Open _Without Mounting", Box::new(move |_, w| super::drives::open_unmounted(w, &vol, super::drives::shower(w, &w.current_pane(), false), None)));
        }
        if let Some(link) = desktoplink::for_volume(v) {
            add("Create _Link on Desktop", Box::new(move |_, w| desktoplink::create(w, std::slice::from_ref(&link))));
        }
        let mut ops = Vec::new();
        if super::drives::can_unmount(v) {
            ops.push(("_Unmount", false));
        }
        if super::drives::can_eject(v) {
            ops.push(("_Eject", true));
        }
        if !ops.is_empty() {
            menu.append(&gtk::SeparatorMenuItem::new());
        }
        for (label, eject) in ops {
            let vol = v.clone();
            add(label, Box::new(move |sb, w| super::drives::unmount_volume(w, &vol, eject, &sb.all_volumes.borrow())));
        }
        menu.append(&gtk::SeparatorMenuItem::new());
        let vol = v.clone();
        add("_Properties…", Box::new(move |_, w| super::drives::show_properties(w, &w.current_pane(), &vol, usage)));
        menu.show_all();
        menu
    }

    fn open(&self, target: &Target, new_tab: bool) {
        let Some(w) = self.window.upgrade() else { return };
        let loc = match target {
            Target::Place(l) => l.clone(),
            Target::Share(uri) => {
                super::network::open_share(&w, uri, new_tab);
                return;
            }
            Target::Mount(m) => match m.root().path() {
                Some(p) => Location::Dir(p),
                None => {
                    super::extensions::open_uri(&w, &m.root().uri());
                    return;
                }
            },
        };
        if new_tab {
            w.add_tab(loc, true);
        } else {
            w.navigate(loc);
        }
    }

    fn info_at(&self, row: &gtk::ListBoxRow) -> Option<(usize, Target)> {
        let i = usize::try_from(row.index()).ok()?;
        self.rows.borrow().get(i).map(|r| (r.index, r.target.clone()))
    }

    fn context_menu(self: &Rc<Self>, row: Option<&gtk::ListBoxRow>, ev: &gdk::EventButton) {
        let menu = self.menu_for(row);
        menu.popup_at_pointer(Some(ev));
    }

    /// The right-click menu of a row (`None`: the empty space below the rows).
    fn menu_for(self: &Rc<Self>, row: Option<&gtk::ListBoxRow>) -> gtk::Menu {
        let menu = gtk::Menu::new();
        let add = |menu: &gtk::Menu, label: &str, enabled: bool, f: Box<dyn Fn()>| {
            let item = super::menuicons::item(label);
            item.set_sensitive(enabled);
            item.connect_activate(move |_| f());
            menu.append(&item);
        };
        let sc = shortcuts();
        let visible: Vec<usize> = sc.0.iter().enumerate().filter(|(_, s)| !s.hidden).map(|(i, _)| i).collect();
        if let Some((index, target)) = row.and_then(|r| self.info_at(r)) {
            let entry = sc.0[index].clone();
            let me = Rc::downgrade(self);
            let t = target.clone();
            add(&menu, "Open in New _Tab", true, Box::new(move || {
                if let Some(sb) = me.upgrade() {
                    sb.open(&t, true);
                }
            }));
            let link = match &target {
                Target::Place(Location::Dir(p)) => desktoplink::for_dir(p, Some(&entry.label())),
                Target::Place(Location::Trash) => Some(desktoplink::for_trash(&entry.label())),
                Target::Place(Location::Drives) => Some(desktoplink::for_drives_page(&entry.label())),
                Target::Place(l @ Location::Network(_)) => Some(desktoplink::for_network_page(&entry.label(), l)),
                Target::Share(uri) => Some(desktoplink::for_share(&entry.label(), uri)),
                Target::Place(_) => None,
                Target::Mount(m) => Some(desktoplink::for_mount(m)),
            };
            let me = Rc::downgrade(self);
            add(&menu, "Create _Link on Desktop", link.is_some(), Box::new(move || {
                if let (Some(w), Some(l)) = (me.upgrade().and_then(|sb| sb.window.upgrade()), &link) {
                    desktoplink::create(&w, std::slice::from_ref(l));
                }
            }));
            if let Target::Mount(m) = &target {
                menu.append(&gtk::SeparatorMenuItem::new());
                let me = Rc::downgrade(self);
                let mnt = m.clone();
                let label = if m.can_eject() { "_Eject" } else { "_Unmount" };
                add(&menu, label, m.can_eject() || m.can_unmount(), Box::new(move || {
                    if let Some(sb) = me.upgrade() {
                        sb.unmount(&mnt);
                    }
                }));
            }
            menu.append(&gtk::SeparatorMenuItem::new());
            if !matches!(target, Target::Mount(_)) {
                let me = Rc::downgrade(self);
                let current = entry.label();
                add(&menu, "_Rename…", true, Box::new(move || {
                    let Some(sb) = me.upgrade() else { return };
                    let Some(w) = sb.window.upgrade() else { return };
                    util::ask_text(&w.win, "Rename Entry", None, "_Name in the side panel (empty for the default):", &current, "_Rename", false, move |name| {
                        edit_shortcuts(|s| s.rename(index, &name));
                    });
                }));
            }
            // Up and down skip hidden entries: they move past what is seen.
            let pos = visible.iter().position(|&i| i == index).unwrap_or(0);
            let prev = pos.checked_sub(1).map(|p| visible[p]);
            let next = visible.get(pos + 1).copied();
            add(&menu, "Move _Up", prev.is_some(), Box::new(move || {
                if let Some(to) = prev {
                    edit_shortcuts(|s| s.move_to(index, to));
                }
            }));
            add(&menu, "Move _Down", next.is_some(), Box::new(move || {
                if let Some(to) = next {
                    edit_shortcuts(|s| s.move_to(index, to));
                }
            }));
            menu.append(&gtk::SeparatorMenuItem::new());
            let hide_label = if entry.kind == Kind::Mounts { "_Hide Mounted Volumes" } else { "_Hide" };
            add(&menu, hide_label, true, Box::new(move || edit_shortcuts(|s| s.set_hidden(index, true))));
            if !entry.kind.is_builtin() {
                add(&menu, "Re_move", true, Box::new(move || edit_shortcuts(|s| {
                    s.remove(index);
                })));
            }
            menu.append(&gtk::SeparatorMenuItem::new());
        }
        let current_dir = self.window.upgrade().and_then(|w| w.current_location().local_path().map(Path::to_path_buf));
        let shown = current_dir.as_ref().is_some_and(|d| sc.0.iter().any(|s| !s.hidden && s.kind == Kind::Dir(d.clone())));
        let at = row.and_then(|r| self.info_at(r)).map(|(i, _)| i + 1);
        add(&menu, "_Add Current Folder", current_dir.is_some() && !shown, Box::new(move || {
            if let Some(d) = current_dir.clone() {
                edit_shortcuts(|s| {
                    s.add_dir(d, at);
                });
            }
        }));
        let hidden: Vec<(usize, String)> = sc.0.iter().enumerate().filter(|(_, s)| s.hidden).map(|(i, s)| (i, s.label())).collect();
        let show = super::menuicons::item("_Show Hidden Entry");
        if hidden.is_empty() {
            show.set_sensitive(false);
        } else {
            let sub = gtk::Menu::new();
            for (i, label) in hidden {
                let item = gtk::MenuItem::with_label(&label);
                item.connect_activate(move |_| edit_shortcuts(|s| s.set_hidden(i, false)));
                sub.append(&item);
            }
            show.set_submenu(Some(&sub));
        }
        menu.append(&show);
        menu.show_all();
        menu
    }

    fn unmount(&self, m: &gio::Mount) {
        let win = self.window.clone();
        let op = self.window.upgrade().map(|w| gtk::MountOperation::new(Some(&w.win)));
        let done = move |res: Result<(), glib::Error>| {
            if let (Err(e), Some(w)) = (res, win.upgrade()) {
                if !e.matches(gio::IOErrorEnum::FailedHandled) {
                    util::show_error(&w.win, "Cannot unmount", &e.to_string());
                }
            }
        };
        if m.can_eject() {
            m.eject_with_operation(gio::MountUnmountFlags::NONE, op.as_ref(), gio::Cancellable::NONE, done);
        } else {
            m.unmount_with_operation(gio::MountUnmountFlags::NONE, op.as_ref(), gio::Cancellable::NONE, done);
        }
    }

    /// Rows can be dragged to another place in the list.
    fn enable_row_drag(&self, row: &gtk::ListBoxRow) {
        let targets = [gtk::TargetEntry::new(ROW_TARGET, gtk::TargetFlags::SAME_APP, 0)];
        row.drag_source_set(gdk::ModifierType::BUTTON1_MASK, &targets, gdk::DragAction::MOVE);
        row.connect_drag_begin(|row, ctx| {
            // The row itself as the drag image.
            let alloc = row.allocation();
            let surface = gtk::cairo::ImageSurface::create(gtk::cairo::Format::ARgb32, alloc.width(), alloc.height());
            if let Ok(surface) = surface {
                if let Ok(cr) = gtk::cairo::Context::new(&surface) {
                    row.draw(&cr);
                }
                ctx.drag_set_icon_surface(&surface);
            }
        });
        row.connect_drag_data_get(|row, _, sel, _, _| {
            sel.set(&gdk::Atom::intern(ROW_TARGET), 8, row.index().to_string().as_bytes());
        });
    }

    /// Where a drop at `y` goes: before the row under it (after it in its lower half), as an
    /// index in the shortcut list.
    fn drop_index(&self, y: i32) -> usize {
        let rows = self.rows.borrow();
        let Some(row) = self.list.row_at_y(y) else { return shortcuts().0.len() };
        let Some(info) = usize::try_from(row.index()).ok().and_then(|i| rows.get(i)) else { return shortcuts().0.len() };
        let alloc = row.allocation();
        if y > alloc.y() + alloc.height() / 2 { info.index + 1 } else { info.index }
    }

    fn connect_drops(self: &Rc<Self>) {
        let targets = [
            gtk::TargetEntry::new(ROW_TARGET, gtk::TargetFlags::SAME_APP, 0),
            gtk::TargetEntry::new(URI_LIST, gtk::TargetFlags::empty(), 1),
        ];
        self.list.drag_dest_set(gtk::DestDefaults::empty(), &targets, gdk::DragAction::MOVE | gdk::DragAction::COPY | gdk::DragAction::LINK);
        let offers = |ctx: &gdk::DragContext, name: &str| ctx.list_targets().iter().any(|a| a.name() == name);
        self.list.connect_drag_motion(move |list, ctx, _, y, time| {
            let action = if offers(ctx, ROW_TARGET) { gdk::DragAction::MOVE } else if offers(ctx, URI_LIST) { gdk::DragAction::LINK } else {
                ctx.drag_status(gdk::DragAction::empty(), time);
                return false;
            };
            match list.row_at_y(y) {
                Some(row) => list.drag_highlight_row(&row),
                None => list.drag_unhighlight_row(),
            }
            ctx.drag_status(action, time);
            true
        });
        self.list.connect_drag_leave(|list, _, _| list.drag_unhighlight_row());
        self.list.connect_drag_drop(move |list, ctx, _, _, time| {
            let want = if offers(ctx, ROW_TARGET) { ROW_TARGET } else if offers(ctx, URI_LIST) { URI_LIST } else { return false };
            list.drag_get_data(ctx, &gdk::Atom::intern(want), time);
            true
        });
        let me = Rc::downgrade(self);
        self.list.connect_drag_data_received(move |list, ctx, _, y, sel, _, time| {
            list.drag_unhighlight_row();
            let Some(sb) = me.upgrade() else { return };
            let at = sb.drop_index(y);
            let ok = if sel.target().name() == ROW_TARGET {
                String::from_utf8_lossy(&sel.data()).parse::<usize>().is_ok_and(|r| sb.move_row(r, at))
            } else {
                let dirs: Vec<PathBuf> = sel.uris().iter().filter_map(|u| glib::filename_from_uri(u).ok().map(|(p, _)| p)).collect();
                add_dirs(dirs, at)
            };
            ctx.drag_finish(ok, false, time);
        });
    }

    /// Moves the entry of list row `row` to shortcut index `at` (a drop position).
    fn move_row(&self, row: usize, at: usize) -> bool {
        let Some(from) = self.rows.borrow().get(row).map(|i| i.index) else { return false };
        let to = if from < at { at - 1 } else { at };
        edit_shortcuts(|s| s.move_to(from, to));
        true
    }

    // ── For the self-test ──

    fn row_labelled(&self, label: &str) -> Result<(usize, gtk::ListBoxRow), String> {
        let i = self.rows.borrow().iter().position(|r| r.label == label).ok_or_else(|| format!("no side panel entry {label:?}"))?;
        Ok((i, self.list.row_at_index(i as i32).ok_or("row missing")?))
    }

    /// The labels of the shortcut rows (mounted volumes left out: they depend on the machine).
    pub fn labels(&self) -> Vec<String> {
        self.rows.borrow().iter().filter(|r| matches!(r.target, Target::Place(_) | Target::Share(_))).map(|r| r.label.clone()).collect()
    }

    /// The labels of the rows marked as the current place.
    pub fn marked(&self) -> Vec<String> {
        let rows = self.rows.borrow();
        (0..rows.len())
            .filter(|&i| self.list.row_at_index(i as i32).is_some_and(|r| r.state_flags().contains(gtk::StateFlags::SELECTED)))
            .map(|i| rows[i].label.clone())
            .collect()
    }

    pub fn click_label(&self, label: &str) -> Result<(), String> {
        self.row_labelled(label)?.1.activate();
        Ok(())
    }

    /// Activates an item of an entry's right-click menu (`label` empty: the menu of the empty
    /// space). `item` is the menu text without mnemonics; `Show Hidden Entry/<name>` picks
    /// from the submenu.
    pub fn menu_item(self: &Rc<Self>, label: &str, item: &str) -> Result<(), String> {
        let row = if label.is_empty() { None } else { Some(self.row_labelled(label)?.1) };
        let menu = self.menu_for(row.as_ref());
        let (first, rest) = item.split_once('/').map_or((item, None), |(a, b)| (a, Some(b)));
        let find = |menu: &gtk::Menu, text: &str| -> Option<gtk::MenuItem> {
            menu.children().into_iter().filter_map(|c| c.downcast::<gtk::MenuItem>().ok()).find(|m| super::menuicons::item_text(&m).is_some_and(|l| l.replace('_', "") == text))
        };
        let mut found = find(&menu, first).ok_or_else(|| format!("no menu item {first:?}"))?;
        if let Some(rest) = rest {
            let sub = found.submenu().and_then(|m| m.downcast::<gtk::Menu>().ok()).ok_or("no submenu")?;
            found = find(&sub, rest).ok_or_else(|| format!("no submenu item {rest:?}"))?;
        }
        if !found.is_sensitive() {
            return Err(format!("menu item {item:?} is disabled"));
        }
        found.activate();
        Ok(())
    }

    /// Drops an entry (as a drag would) before the entry `before` (empty: at the end).
    pub fn drag_before(&self, label: &str, before: &str) -> Result<(), String> {
        let (row, _) = self.row_labelled(label)?;
        let at = self.index_before(before)?;
        self.move_row(row, at);
        Ok(())
    }

    /// Drops folders (as from the file list) before the entry `before` (empty: at the end).
    pub fn drop_dirs_before(&self, dirs: Vec<PathBuf>, before: &str) -> Result<(), String> {
        let at = self.index_before(before)?;
        if add_dirs(dirs, at) { Ok(()) } else { Err("nothing was added".into()) }
    }

    fn index_before(&self, before: &str) -> Result<usize, String> {
        if before.is_empty() {
            return Ok(shortcuts().0.len());
        }
        let (i, _) = self.row_labelled(before)?;
        Ok(self.rows.borrow()[i].index)
    }

    /// The drive rows as `name : place` (tests).
    pub fn drive_texts(&self) -> Vec<String> {
        // "~" written out, so a script can name the folder whichever home it runs under.
        let home = format!("{}/", glib::home_dir().display());
        self.drive_rows
            .borrow()
            .iter()
            .map(|(v, _)| {
                let place = drive_place(v);
                let place = if place == "~" { home.trim_end_matches('/').to_string() } else { place.strip_prefix("~/").map_or(place.clone(), |rest| format!("{home}{rest}")) };
                format!("{} : {}", v.title(), place)
            })
            .collect()
    }

    /// The drives shown, with where they are mounted (tests).
    pub fn drive_mounts(&self) -> Vec<PathBuf> {
        self.drive_rows.borrow().iter().flat_map(|(v, _)| v.mount_points.clone()).collect()
    }

    /// The drive rows marked as the current place, as `name : place` (tests).
    pub fn drives_marked(&self) -> Vec<String> {
        let texts = self.drive_texts();
        (0..texts.len())
            .filter(|&i| self.drives.row_at_index(i as i32).is_some_and(|r| r.state_flags().contains(gtk::StateFlags::SELECTED)))
            .map(|i| texts[i].clone())
            .collect()
    }

    fn drive_labelled(&self, text: &str) -> Result<(gtk::ListBoxRow, Volume, Option<Usage>), String> {
        let i = self.drive_texts().iter().position(|t| t == text).ok_or_else(|| format!("no drive {text:?}, have {:?}", self.drive_texts()))?;
        let row = self.drives.row_at_index(i as i32).ok_or("row missing")?;
        let (v, u) = self.drive_rows.borrow()[i].clone();
        Ok((row, v, u))
    }

    /// Clicks a drive row, `name : place` (tests).
    pub fn click_drive(&self, text: &str) -> Result<(), String> {
        let (row, ..) = self.drive_labelled(text)?;
        if !row.is_sensitive() {
            return Err("the drive is busy".into());
        }
        row.activate();
        Ok(())
    }

    /// The items of an entry's right-click menu (`label` empty: of the empty space) shown
    /// without an icon (tests).
    pub fn menu_without_icon(self: &Rc<Self>, label: &str) -> Result<Vec<String>, String> {
        let row = if label.is_empty() { None } else { Some(self.row_labelled(label)?.1) };
        Ok(super::menuicons::without_icon(&self.menu_for(row.as_ref())))
    }

    /// Activates an item (menu text without mnemonics) of a drive row's right-click menu (tests).
    pub fn drive_menu_item(self: &Rc<Self>, text: &str, item: &str) -> Result<(), String> {
        let (_, v, u) = self.drive_labelled(text)?;
        let menu = self.drive_menu(&v, u);
        let found = menu
            .children()
            .into_iter()
            .filter_map(|c| c.downcast::<gtk::MenuItem>().ok())
            .find(|m| super::menuicons::item_text(&m).is_some_and(|l| l.replace('_', "") == item))
            .ok_or_else(|| format!("no menu item {item:?}"))?;
        found.activate();
        Ok(())
    }

    /// Picks an item of a tree folder's right-click menu (tests).
    pub fn tree_menu_item(self: &Rc<Self>, dir: &Path, item: &str) -> Result<(), String> {
        self.tree_path_of(dir).ok_or("folder not in tree")?;
        let menu = self.tree_menu(dir);
        let found = menu
            .children()
            .into_iter()
            .filter_map(|c| c.downcast::<gtk::MenuItem>().ok())
            .find(|m| super::menuicons::item_text(&m).is_some_and(|l| l.replace('_', "") == item))
            .ok_or_else(|| format!("no menu item {item:?}"))?;
        found.activate();
        Ok(())
    }

    /// The folder at the top of the tree.
    pub fn root_path(&self) -> Option<PathBuf> {
        self.root.borrow().clone()
    }

    /// The folder selected in the tree.
    pub fn selected_path(&self) -> Option<PathBuf> {
        let (model, iter) = self.tree.selection().selected()?;
        let p: String = model.value(&iter, T_PATH as i32).get().ok()?;
        Some(PathBuf::from(p))
    }

    fn tree_path_of(&self, dir: &Path) -> Option<gtk::TreePath> {
        let mut found = None;
        self.store.foreach(|m, path, iter| {
            let p: String = m.value(iter, T_PATH as i32).get().unwrap_or_default();
            if Path::new(&p) == dir {
                found = Some(path.clone());
                return true;
            }
            false
        });
        found
    }

    /// Re-reads the subfolders of `dir` if the tree already shows them (after changes).
    pub fn refresh_dir(&self, dir: &Path) {
        let Some(p) = self.tree_path_of(dir) else { return };
        let Some(iter) = self.store.iter(&p) else { return };
        let loaded: bool = self.store.value(&iter, T_LOADED as i32).get().unwrap_or(false);
        let has_children = self.store.iter_children(Some(&iter)).is_some();
        if !loaded || !has_children && !self.tree.row_expanded(&p) {
            // Never read, or known to be empty and closed: read when opened.
            if !has_children {
                self.add_placeholder(&iter);
                self.store.set_value(&iter, T_LOADED, &false.to_value());
            }
            return;
        }
        self.store.set_value(&iter, T_LOADED, &false.to_value());
        self.load_children(&iter, None);
    }

    /// The subfolder names the tree shows below `dir` (tests).
    pub fn children_of(&self, dir: &Path) -> Vec<String> {
        let Some(iter) = self.tree_path_of(dir).and_then(|p| self.store.iter(&p)) else { return Vec::new() };
        let mut out = Vec::new();
        for c in util::child_iters(&self.store, Some(&iter)) {
            let path: String = self.store.value(&c, T_PATH as i32).get().unwrap_or_default();
            if !path.is_empty() {
                out.push(self.store.value(&c, T_NAME as i32).get().unwrap_or_default());
            }
        }
        out
    }

    /// Expands a folder once, like a click on its triangle (it must be shown).
    pub fn expand(&self, dir: &Path) -> bool {
        match self.tree_path_of(dir) {
            Some(p) => {
                self.tree.expand_row(&p, false);
                true
            }
            None => false,
        }
    }

    /// The folder is expanded and shows its real subfolders (not the placeholder).
    pub fn expanded_with_children(&self, dir: &Path) -> bool {
        let Some(p) = self.tree_path_of(dir) else { return false };
        let Some(iter) = self.store.iter(&p) else { return false };
        let first: Option<String> = self.store.iter_children(Some(&iter)).map(|c| self.store.value(&c, T_PATH as i32).get().unwrap_or_default());
        self.tree.row_expanded(&p) && first.is_some_and(|f| !f.is_empty())
    }

    /// Selects a folder in the tree as if clicked (it must be shown).
    pub fn click(&self, dir: &Path) -> bool {
        let mut found = None;
        self.store.foreach(|m, path, iter| {
            let p: String = m.value(iter, T_PATH as i32).get().unwrap_or_default();
            if Path::new(&p) == dir {
                found = Some(path.clone());
                return true;
            }
            false
        });
        match found {
            Some(p) => {
                // Like a real click: the cursor moves there too.
                self.tree.set_cursor(&p, None::<&gtk::TreeViewColumn>, false);
                true
            }
            None => false,
        }
    }

    fn connect(self: &Rc<Self>) {
        let me = Rc::downgrade(self);
        self.drives.connect_row_activated(move |_, row| {
            let Some(sb) = me.upgrade() else { return };
            if let Some((v, _)) = sb.drive_at(row) {
                sb.open_drive(&v, false);
            }
        });
        let me = Rc::downgrade(self);
        self.drives.connect_button_press_event(move |list, ev| {
            let Some(sb) = me.upgrade() else { return glib::Propagation::Proceed };
            if ev.event_type() != gdk::EventType::ButtonPress {
                return glib::Propagation::Proceed;
            }
            let Some((v, u)) = list.row_at_y(ev.position().1 as i32).and_then(|r| sb.drive_at(&r)) else { return glib::Propagation::Proceed };
            match ev.button() {
                3 => {
                    sb.drive_menu(&v, u).popup_at_pointer(Some(ev));
                    glib::Propagation::Stop
                }
                2 => {
                    sb.open_drive(&v, true);
                    glib::Propagation::Stop
                }
                _ => glib::Propagation::Proceed,
            }
        });
        let me = Rc::downgrade(self);
        self.list.connect_row_activated(move |_, row| {
            let Some(sb) = me.upgrade() else { return };
            if let Some((_, target)) = sb.info_at(row) {
                sb.open(&target, false);
            }
        });
        let me = Rc::downgrade(self);
        self.list.connect_button_press_event(move |list, ev| {
            let Some(sb) = me.upgrade() else { return glib::Propagation::Proceed };
            if ev.event_type() != gdk::EventType::ButtonPress {
                return glib::Propagation::Proceed;
            }
            let row = list.row_at_y(ev.position().1 as i32);
            match ev.button() {
                3 => {
                    sb.context_menu(row.as_ref(), ev);
                    glib::Propagation::Stop
                }
                2 => {
                    if let Some((_, target)) = row.as_ref().and_then(|r| sb.info_at(r)) {
                        sb.open(&target, true);
                    }
                    glib::Propagation::Stop
                }
                _ => glib::Propagation::Proceed,
            }
        });
        self.connect_drops();
        // Files dropped on a folder of the tree go into it, as onto a folder in the list.
        if let Some(w) = self.window.upgrade() {
            let all = gdk::DragAction::COPY | gdk::DragAction::MOVE | gdk::DragAction::LINK | gdk::DragAction::ASK;
            self.tree.drag_dest_set(gtk::DestDefaults::empty(), &super::dnd::drop_targets(), all);
            let me = Rc::downgrade(self);
            super::dnd::connect_drops(self.tree.upcast_ref(), &w, move |_, x, y| {
                let sb = me.upgrade()?;
                let (bx, by) = sb.tree.convert_widget_to_bin_window_coords(x, y);
                let path = sb.tree.path_at_pos(bx, by).and_then(|(p, ..)| p)?;
                let dir = sb.tree_dir_at(&path)?;
                Some((Location::Dir(dir), Some(path)))
            });
        }

        let me = Rc::downgrade(self);
        self.tree.connect_button_press_event(move |tree, ev| {
            let Some(sb) = me.upgrade() else { return glib::Propagation::Proceed };
            if ev.event_type() != gdk::EventType::ButtonPress || ev.button() != 3 {
                return glib::Propagation::Proceed;
            }
            let (x, y) = ev.position();
            let Some(dir) = tree.path_at_pos(x as i32, y as i32).and_then(|(p, ..)| sb.tree_dir_at(&p?)) else { return glib::Propagation::Proceed };
            sb.tree_menu(&dir).popup_at_pointer(Some(ev));
            glib::Propagation::Stop
        });
        let me = Rc::downgrade(self);
        self.tree.connect_test_expand_row(move |_, iter, _| {
            if let Some(sb) = me.upgrade() {
                sb.load_children(iter, None);
            }
            glib::Propagation::Proceed
        });
        let me = Rc::downgrade(self);
        self.tree.selection().connect_changed(move |sel| {
            let Some(sb) = me.upgrade() else { return };
            if sb.syncing.get() {
                return;
            }
            let Some((model, iter)) = sel.selected() else { return };
            let path: String = model.value(&iter, T_PATH as i32).get().unwrap_or_default();
            if path.is_empty() {
                return;
            }
            // Navigating can rebuild this tree (a new root), which must not happen inside
            // the tree's own selection handling: GTK crashes clearing a store it is
            // still walking.
            let win = sb.window.clone();
            glib::idle_add_local_once(move || {
                if let Some(w) = win.upgrade() {
                    let target = Location::Dir(PathBuf::from(path));
                    if w.current_location() != target {
                        w.current_pane().navigate(target);
                    }
                }
            });
        });
        let me = Rc::downgrade(self);
        self.tree.connect_button_press_event(move |tree, ev| {
            let Some(sb) = me.upgrade() else { return glib::Propagation::Proceed };
            if ev.button() == 2 && ev.event_type() == gdk::EventType::ButtonPress {
                let (x, y) = ev.position();
                if let Some((Some(path), ..)) = tree.path_at_pos(x as i32, y as i32) {
                    if let Some(iter) = sb.store.iter(&path) {
                        let p: String = sb.store.value(&iter, T_PATH as i32).get().unwrap_or_default();
                        if let Some(w) = sb.window.upgrade() {
                            w.add_tab(Location::Dir(PathBuf::from(p)), false);
                        }
                    }
                }
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        let win = self.window.clone();
        self.split.connect_position_notify(move |p| {
            if let Some(w) = win.upgrade() {
                w.app.settings.borrow_mut().sidebar_split = p.position();
                w.app.save_settings_soon();
            }
        });
    }

    /// Show or hide the tree and pick its root after a settings change.
    pub fn apply_settings(&self) {
        let Some(w) = self.window.upgrade() else { return };
        let show = w.app.settings.borrow().show_tree;
        self.tree_box.set_visible(show);
        *self.root.borrow_mut() = None;
        self.location_changed();
    }

    fn wanted_root(&self, current: Option<&Path>) -> Option<PathBuf> {
        let w = self.window.upgrade()?;
        let mode = w.app.settings.borrow().tree_root;
        match mode {
            TreeRoot::Home => Some(glib::home_dir()),
            // Unix has the one root "/"; Windows has no "/", so the tree of a folder roots
            // at the root of its volume (the drive page already is the “everything” view).
            TreeRoot::Filesystem => Some(current.map(|c| c.ancestors().last().unwrap_or(c)).unwrap_or_else(|| Path::new(if cfg!(windows) { "\\" } else { "/" })).to_path_buf()),
            TreeRoot::Current => current.map(Path::to_path_buf),
        }
    }

    fn location_changed(&self) {
        let Some(w) = self.window.upgrade() else { return };
        let loc = w.current_location();
        let dir = loc.nearest_dir();
        self.mark_current();
        if !w.app.settings.borrow().show_tree {
            return;
        }
        let Some(root) = self.wanted_root(dir.as_deref()) else { return };
        if self.root.borrow().as_ref() != Some(&root) {
            self.set_root(&root);
        }
        if let Some(d) = dir {
            self.reveal(&d);
        }
    }

    fn set_root(&self, root: &Path) {
        *self.root.borrow_mut() = Some(root.to_path_buf());
        // Removing the selected row changes the selection; that is not a click.
        let was = self.syncing.replace(true);
        self.store.clear();
        self.syncing.set(was);
        let name = if root == Path::new("/") {
            "File System".to_string()
        } else if root == glib::home_dir() {
            "Home".to_string()
        } else {
            root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| root.display().to_string())
        };
        let icon: gio::Icon = if root == Path::new("/") {
            gio::ThemedIcon::from_names(&["drive-harddisk", "folder"]).upcast()
        } else if root == glib::home_dir() {
            gio::ThemedIcon::from_names(&["user-home", "folder"]).upcast()
        } else {
            util::folder_icon()
        };
        let iter = self.store.insert_with_values(None, None, &[(T_ICON, &icon), (T_NAME, &name), (T_PATH, &root.to_string_lossy().to_string()), (T_LOADED, &false)]);
        self.add_placeholder(&iter);
        if let Some(p) = self.store.path(&iter) {
            self.load_children(&iter, None);
            self.tree.expand_row(&p, false);
        }
    }

    fn add_placeholder(&self, parent: &gtk::TreeIter) {
        self.store.insert_with_values(Some(parent), None, &[(T_NAME, &"…"), (T_PATH, &String::new()), (T_LOADED, &true)]);
    }

    /// Reads the subfolders of a node (once), then continues with `then`.
    fn load_children(&self, iter: &gtk::TreeIter, then: Option<Box<dyn FnOnce(&Sidebar)>>) {
        let loaded: bool = self.store.value(iter, T_LOADED as i32).get().unwrap_or(false);
        let path: String = self.store.value(iter, T_PATH as i32).get().unwrap_or_default();
        if loaded {
            // Still being filled: what comes next waits until every subfolder is there.
            if let Some(load) = self.loads.borrow_mut().get_mut(&path) {
                load.then.extend(then);
                return;
            }
            if let Some(f) = then {
                f(self);
            }
            return;
        }
        self.store.set_value(iter, T_LOADED, &true.to_value());
        let show_hidden = self.window.upgrade().is_some_and(|w| w.app.settings.borrow().show_hidden);
        let Some(tree_path) = self.store.path(iter) else { return };
        let row = gtk::TreeRowReference::new(&self.store, &tree_path);
        let me = SIDEBARS.with(|s| s.borrow().iter().find(|(_, sb)| std::ptr::eq(&**sb, self)).map(|(_, sb)| Rc::downgrade(sb)));
        let Some(me) = me else { return };
        // A reading of this folder still filling its node stops; what it was to run waits for this one.
        let ticket = self.load_tickets.get() + 1;
        self.load_tickets.set(ticket);
        {
            let mut loads = self.loads.borrow_mut();
            let load = loads.entry(path.clone()).or_insert_with(|| Load { ticket, then: Vec::new() });
            load.ticket = ticket;
            load.then.extend(then);
        }
        glib::spawn_future_local(async move {
            const SLICE: std::time::Duration = std::time::Duration::from_millis(10);
            let key = path.clone();
            let dirs = gio::spawn_blocking(move || subfolders(Path::new(&path), show_hidden)).await.unwrap_or_default();
            let current = |sb: &Sidebar| sb.loads.borrow().get(&key).is_some_and(|l| l.ticket == ticket);
            let Some(sb) = me.upgrade() else { return };
            if !current(&sb) {
                return;
            }
            let node = |sb: &Sidebar| row.as_ref().and_then(|r| r.path()).and_then(|p| sb.store.iter(&p));
            let Some(iter) = node(&sb) else {
                sb.loads.borrow_mut().remove(&key);
                return;
            };
            // Add the real subfolders first, then drop the placeholder: a row that is left
            // without children for a moment gets collapsed by GTK, which made the first
            // click on an expander look like it did nothing.
            let old = util::child_iters(&sb.store, Some(&iter));
            // Each goes in near the front, the last first (an append walks every child already
            // there), and a big folder comes in slices of a few milliseconds, so that the window
            // draws and takes clicks meanwhile: 20 000 subfolders held it for seconds in one go.
            // Behind a lone placeholder: the tree view takes a row away that stands behind 20 000
            // others for a second.
            let at = if old.len() == 1 { 1 } else { 0 };
            let mut rest = dirs.into_iter().rev();
            let mut iter = iter;
            loop {
                let began = std::time::Instant::now();
                let mut done = true;
                for d in rest.by_ref() {
                    let icon = super::util::icon_for_entry(&d.entry);
                    let child = sb.store.insert_with_values(Some(&iter), Some(at), &[(T_ICON, &icon), (T_NAME, &d.name), (T_PATH, &d.entry.path.to_string_lossy().to_string()), (T_LOADED, &!d.has_children)]);
                    if d.has_children {
                        sb.add_placeholder(&child);
                    }
                    if began.elapsed() >= SLICE {
                        done = false;
                        break;
                    }
                }
                if done {
                    break;
                }
                glib::timeout_future_with_priority(glib::Priority::DEFAULT_IDLE, std::time::Duration::ZERO).await;
                if !current(&sb) {
                    // A newer reading took the node over: it takes away what this one put in too.
                    return;
                }
                let Some(again) = node(&sb) else {
                    sb.loads.borrow_mut().remove(&key);
                    return;
                };
                iter = again;
            }
            for c in old {
                sb.store.remove(&c);
            }
            let then = sb.loads.borrow_mut().remove(&key).map(|l| l.then).unwrap_or_default();
            for f in then {
                f(&sb);
            }
        });
    }

    /// Expands the tree down to `dir` and selects it.
    fn reveal(&self, dir: &Path) {
        let Some(root) = self.root.borrow().clone() else { return };
        let Some(root_iter) = self.store.iter_first() else { return };
        let Ok(rest) = dir.strip_prefix(&root) else {
            self.syncing.set(true);
            self.tree.selection().unselect_all();
            self.syncing.set(false);
            return;
        };
        let parts: Vec<String> = rest.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
        self.reveal_step(root_iter, parts, 0);
    }

    fn reveal_step(&self, iter: gtk::TreeIter, parts: Vec<String>, i: usize) {
        if i == parts.len() {
            if let Some(p) = self.store.path(&iter) {
                self.syncing.set(true);
                self.tree.expand_to_path(&p);
                self.tree.selection().select_path(&p);
                self.tree.scroll_to_cell(Some(&p), None::<&gtk::TreeViewColumn>, false, 0.0, 0.0);
                self.syncing.set(false);
            }
            return;
        }
        let Some(path) = self.store.path(&iter) else { return };
        let row = gtk::TreeRowReference::new(&self.store, &path);
        self.load_children(
            &iter,
            Some(Box::new(move |sb: &Sidebar| {
                let Some(iter) = row.and_then(|r| r.path()).and_then(|p| sb.store.iter(&p)) else { return };
                for c in util::child_iters(&sb.store, Some(&iter)) {
                    let name: String = sb.store.value(&c, T_NAME as i32).get().unwrap_or_default();
                    if name == parts[i] {
                        sb.reveal_step(c, parts, i + 1);
                        return;
                    }
                }
                // A hidden folder while hidden files are off: show just this one, since the
                // user is in it.
                let parent: String = sb.store.value(&iter, T_PATH as i32).get().unwrap_or_default();
                let full = Path::new(&parent).join(&parts[i]);
                if let Ok(entry) = failbrauwser::fs::FileEntry::stat(&full) {
                    if entry.is_dir_like() {
                        let icon = util::icon_for_entry(&entry);
                        let c = sb.store.insert_with_values(Some(&iter), None, &[(T_ICON, &icon), (T_NAME, &parts[i]), (T_PATH, &full.to_string_lossy().to_string()), (T_LOADED, &false)]);
                        sb.add_placeholder(&c);
                        sb.reveal_step(c, parts, i + 1);
                        return;
                    }
                }
                if let Some(p) = sb.store.path(&iter) {
                    sb.syncing.set(true);
                    sb.tree.expand_to_path(&p);
                    sb.tree.selection().select_path(&p);
                    sb.syncing.set(false);
                }
            })),
        );
    }
}

struct Subfolder {
    name: String,
    entry: failbrauwser::fs::FileEntry,
    has_children: bool,
}

/// The subfolders of `dir`, sorted, each with whether it has subfolders itself.
/// Runs on a worker thread.
fn subfolders(dir: &Path, show_hidden: bool) -> Vec<Subfolder> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut v: Vec<Subfolder> = rd
        .filter_map(Result::ok)
        .filter(|e| show_hidden || !e.file_name().to_string_lossy().starts_with('.'))
        .filter_map(|e| failbrauwser::fs::FileEntry::stat(&e.path()).ok())
        .filter(|e| e.is_dir_like())
        .map(|e| Subfolder { name: e.display_name(), has_children: has_subfolders(&e.path, show_hidden), entry: e })
        .collect();
    v.sort_by(|a, b| failbrauwser::fs::format::natural_cmp(&a.name, &b.name));
    v
}

/// Cheap check whether a folder has any subfolder (stops at the first).
fn has_subfolders(dir: &Path, show_hidden: bool) -> bool {
    let Ok(rd) = std::fs::read_dir(dir) else { return false };
    rd.filter_map(Result::ok).take(2000).any(|e| {
        (show_hidden || !e.file_name().to_string_lossy().starts_with('.'))
            && e.file_type().map(|t| t.is_dir()).unwrap_or(false)
    })
}
