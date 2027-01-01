#![windows_subsystem = "windows"]
mod backup;
mod i18n;
mod model;
mod probe;
mod rdp;
mod sftp;
mod smb;
mod ssh;
mod theme;
mod update;
mod vnc;
mod web;

use eframe::egui::{self, Color32, CornerRadius, Frame, Margin, RichText, Stroke, vec2};
use egui_dock::{DockArea, DockState, Style, TabViewer};
use egui_xterm::TerminalRuntime;
use egui_xterm::pty::{PtyBackend, PtyConfig};
use i18n::{tr, trf};
use model::{Node, Os, Protocol, Quality, Sound, Store};
use std::collections::HashSet;
use theme::{Icon, with_icon};

/// Old project name, kept: renaming it would orphan the passwords already saved.
const KEYRING_SERVICE: &str = "RustRemoteMG";
/// Key in `collapsed` for the "Favoritos" section (node ids start at 1).
const FAVORITES: u64 = 0;
/// Tab uid of the permanent "Início" tab (node ids start at 1, so 0 is free).
const HOME: u64 = 0;
/// Quick-connect tabs use node ids from here down, far from saved ids, so they never match one.
const QUICK_BASE: u64 = u64::MAX / 2;
/// How often a running app looks for a new release.
const UPDATE_EVERY: std::time::Duration = std::time::Duration::from_secs(3600);

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// "agora", "há 5 min", "há 3 h", "ontem", "há 4 dias".
fn ago(then: u64, now: u64) -> String {
    let s = now.saturating_sub(then);
    match s {
        0..60 => tr("agora").into(),
        60..3600 => trf("há {} min", s / 60),
        3600..86400 => trf("há {} h", s / 3600),
        86400..172800 => tr("ontem").into(),
        _ => trf("há {} dias", s / 86400),
    }
}

/// Local date and time, "2026-12-28 20:59"; empty if Windows cannot convert it.
fn date(secs: u64) -> String {
    use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
    // FILETIME counts 100 ns steps from 1601.
    let t = (secs + 11_644_473_600) * 10_000_000;
    let ft = FILETIME { dwLowDateTime: t as u32, dwHighDateTime: (t >> 32) as u32 };
    let (mut utc, mut loc) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    // SAFETY: pointers to live stack values.
    let ok = unsafe {
        FileTimeToSystemTime(&ft, &mut utc).is_ok() && SystemTimeToTzSpecificLocalTime(None, &utc, &mut loc).is_ok()
    };
    if !ok {
        return String::new();
    }
    format!("{:04}-{:02}-{:02} {:02}:{:02}", loc.wYear, loc.wMonth, loc.wDay, loc.wHour, loc.wMinute)
}

fn main() -> eframe::Result {
    // Must run first: Velopack calls the exe with install/update/uninstall hooks and applies a
    // downloaded update before the app starts.
    velopack::VelopackApp::build().run();
    // wgpu picks Vulkan first, and some Windows Vulkan drivers crash (0xC0000005) creating the device; DX12 is stable.
    if std::env::var_os("WGPU_BACKEND").is_none() {
        // SAFETY: single-threaded at this point, before eframe starts.
        unsafe { std::env::set_var("WGPU_BACKEND", "dx12") };
    }
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("rustyRemote")
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([900.0, 560.0])
            .with_icon(std::sync::Arc::new(app_icon())),
        ..Default::default()
    };
    eframe::run_native(
        "rustyRemote",
        options,
        Box::new(|cc| Ok(Box::new(App::new(cc)))),
    )
}

/// Connections inside a folder, subfolders included.
fn host_count(store: &Store, folder: u64) -> usize {
    store
        .children(Some(folder))
        .map(|c| {
            if c.is_folder {
                host_count(store, c.id)
            } else {
                1
            }
        })
        .sum()
}

fn node_icon(n: &Node) -> Icon {
    match (n.is_folder, n.os) {
        (true, _) => Icon::Folder,
        _ if n.protocol.is_web() => Icon::Globe,
        // Lucide has no brand logos: four tiles read as Windows, a terminal as Linux.
        (_, Os::Windows) => Icon::Grid2x2,
        (_, Os::Linux) => Icon::SquareTerminal,
    }
}

fn keyring(id: u64) -> Option<keyring::Entry> {
    keyring::Entry::new(KEYRING_SERVICE, &id.to_string()).ok()
}

fn forget_passwords(ids: &[u64]) {
    for &id in ids {
        if let Some(e) = keyring(id) {
            let _ = e.delete_credential();
        }
    }
}

enum Session {
    Home,
    Ssh(TerminalRuntime<ssh::SshInput>),
    Rdp(rdp::RdpSession),
    /// RDP waits for its first frame so it knows the tab rect.
    RdpPending(Node),
    Web(web::WebTab),
    /// Like RdpPending: the page is created once the tab rect is known.
    WebPending(Node),
    Vnc(vnc::VncTab, Node),
    Failed {
        node: Node,
        msg: String,
    },
}

fn start(ctx: &egui::Context, node: Node) -> Session {
    if node.host.trim().is_empty() {
        return Session::Failed {
            node,
            msg: tr("Defina o host ou IP no painel da conexão.").into(),
        };
    }
    match node.protocol {
        Protocol::Rdp => Session::RdpPending(node),
        Protocol::Ssh => spawn_ssh(ctx, node),
        Protocol::Http => Session::WebPending(node),
        Protocol::Vnc => {
            let pw = keyring(node.cred_id()).and_then(|e| e.get_password().ok());
            Session::Vnc(vnc::VncTab::connect(ctx, &node.host, node.port, &node.username, pw), node)
        }
    }
}

/// The terminal widget's own labels (it ships them in English).
fn term_label(s: &str) -> String {
    match s {
        "Copy" => tr("Copiar"),
        "Paste" => tr("Colar"),
        "Find..." => tr("Localizar…"),
        "Previous Prompt" => tr("Comando anterior"),
        "Next Prompt" => tr("Próximo comando"),
        "Clear Scrollback" => tr("Limpar histórico da tela"),
        "Search..." => tr("Pesquisar…"),
        "Match case" => tr("Diferenciar maiúsculas"),
        "Match whole word" => tr("Palavra inteira"),
        "Use regular expression" => tr("Usar expressão regular"),
        other => other,
    }
    .to_string()
}

fn spawn_ssh(ctx: &egui::Context, node: Node) -> Session {
    // A host/user starting with '-' would be parsed by ssh as an option (e.g. -oProxyCommand).
    if node.host.starts_with('-') || node.username.starts_with('-') {
        return Session::Failed {
            node,
            msg: tr("Host ou usuário inválido.").into(),
        };
    }
    let target = if node.username.is_empty() {
        node.host.clone()
    } else {
        format!("{}@{}", node.username, node.host)
    };
    let cfg = PtyConfig {
        shell: Some("ssh".into()),
        args: vec!["-p".into(), node.port.to_string(), "--".into(), target],
        ..Default::default()
    };
    let ctx = ctx.clone();
    match PtyBackend::spawn_with_repaint(cfg, Box::new(move || ctx.request_repaint())) {
        Ok(pty) => {
            let pw = keyring(node.cred_id()).and_then(|e| e.get_password().ok());
            let _ = egui_xterm::TRANSLATE.set(term_label);
            let mut term = TerminalRuntime::new(ssh::SshInput::new(pty, pw));
            term.config_mut().extra_menu = vec![tr("Arquivos (SFTP)").into()];
            Session::Ssh(term)
        }
        Err(e) => Session::Failed {
            node,
            msg: trf("O ssh não iniciou: {}", e),
        },
    }
}

struct FilesWin {
    uid: u64,
    node: u64,
    title: String,
    panel: Box<sftp::Panel>,
}

fn files_id(uid: u64) -> egui::Id {
    egui::Id::new(("sftp_win", uid))
}

struct Tab {
    uid: u64,
    node: u64,
    title: String,
    session: Session,
}

enum Action {
    Open(u64),
    /// SFTP file browser tab for an SSH host.
    Files(u64),
    /// Highlight in the list without opening the form.
    Select(u64),
    Edit(u64),
    Duplicate(u64),
    ToggleFavorite(u64),
    /// Drag and drop in the sidebar: node id, new parent folder.
    Move(u64, u64),
    /// Dragged node dropped on a connection: goes right before it.
    Place(u64, u64),
    SortFolder(u64),
    /// Open an unsaved connection from the Home quick-connect bar.
    Quick(Node),
    Rename(u64),
    TogglePin,
    ToggleTheme,
    Export,
    About,
    Trash,
    Import,
    Delete(u64),
    /// HTTP tab: open this site from now on even though its certificate is not trusted.
    TrustCert(u64),
    New {
        folder: bool,
    },
    Home,
}

struct App {
    store: Store,
    hwnd: isize,
    selected: Option<u64>,
    inspector: bool,
    search: String,
    pw_buf: String,
    port_buf: String,
    pw_for: Option<u64>,
    confirm_delete: Option<u64>,
    /// Open export/import password dialog.
    backup: Option<BackupDialog>,
    /// Success message (green), next to `status` (errors).
    notice: String,
    collapsed: HashSet<u64>,
    /// Unpinned sidebar currently shown as an overlay next to the rail.
    flyout: bool,
    /// Inline rename in the sidebar: node id and the text being typed.
    renaming: Option<(u64, String)>,
    rename_focus: bool,
    dock: DockState<Tab>,
    next_tab: u64,
    /// SFTP file windows floating over the tabs, so the terminal stays usable behind them.
    files: Vec<FilesWin>,
    status: String,
    /// Home quick-connect bar: typed target and protocol.
    quick: String,
    quick_proto: Protocol,
    home_collapsed: HashSet<String>,
    probe: probe::Prober,
    /// "Sobre" dialog open.
    about: bool,
    /// "Excluídos recentemente" open, its search, and "delete all" waiting for a second click.
    trash_open: bool,
    trash_query: String,
    trash_all: bool,
    /// Ctrl+K search: typed text and highlighted row; `None` = closed.
    palette: Option<(String, usize)>,
    updater: update::Updater,
    last_check: std::time::Instant,
}

impl App {
    fn new(cc: &eframe::CreationContext) -> Self {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let mut store = Store::load();
        let expired = store.expire(now());
        if !expired.is_empty() {
            forget_passwords(&expired);
            let _ = store.save();
        }
        let updater = update::Updater::new();
        if !store.auto_update_off {
            updater.check(&cc.egui_ctx);
        }
        theme::install(&cc.egui_ctx, store.light_theme);
        i18n::set_english(store.english);
        let hwnd = match cc.window_handle().map(|h| h.as_raw()) {
            Ok(RawWindowHandle::Win32(h)) => h.hwnd.get(),
            _ => 0,
        };
        clip_children(hwnd);
        style_titlebar(hwnd);
        let home = Tab {
            uid: HOME,
            node: 0,
            title: with_icon(Icon::House, tr("Início")),
            session: Session::Home,
        };
        Self {
            store,
            hwnd,
            selected: None,
            inspector: false,
            search: String::new(),
            pw_buf: String::new(),
            port_buf: String::new(),
            pw_for: None,
            confirm_delete: None,
            backup: None,
            notice: String::new(),
            collapsed: HashSet::new(),
            flyout: false,
            renaming: None,
            rename_focus: false,
            dock: DockState::new(vec![home]),
            next_tab: HOME,
            files: Vec::new(),
            status: String::new(),
            quick: String::new(),
            quick_proto: Protocol::Rdp,
            home_collapsed: HashSet::new(),
            probe: probe::Prober::start(cc.egui_ctx.clone()),
            about: false,
            trash_open: false,
            trash_query: String::new(),
            trash_all: false,
            palette: None,
            updater,
            last_check: std::time::Instant::now(),
        }
    }

    fn save(&mut self) {
        if let Err(e) = self.store.save() {
            self.status = trf("Não foi possível salvar as conexões: {}", e);
        }
    }

    fn apply(&mut self, ctx: &egui::Context, actions: Vec<Action>) {
        for a in actions {
            match a {
                Action::Open(id) => {
                    self.flyout = false;
                    self.open(ctx, id);
                }
                Action::Files(id) => {
                    self.flyout = false;
                    self.open_files(ctx, id);
                }
                Action::Edit(id) => {
                    self.selected = Some(id);
                    self.inspector = true;
                }
                Action::Delete(id) => self.confirm_delete = Some(id),
                Action::New { folder } => self.add(folder),
                Action::Select(id) => {
                    self.selected = Some(id);
                    self.inspector = false;
                }
                Action::Rename(id) => {
                    if let Some(n) = self.store.get(id) {
                        self.renaming = Some((id, n.name.clone()));
                        self.rename_focus = true;
                        self.selected = Some(id);
                    }
                }
                Action::Quick(node) => {
                    self.next_tab += 1;
                    let tab = Tab {
                        uid: self.next_tab,
                        node: node.id,
                        title: with_icon(node_icon(&node), &node.name),
                        session: start(ctx, node),
                    };
                    self.dock.push_to_focused_leaf(tab);
                }
                Action::Move(id, folder) => {
                    // A folder cannot go into itself or one of its own subfolders.
                    if id != folder && !self.store.is_within(folder, id) {
                        if let Some(n) = self.store.get_mut(id).filter(|n| n.parent != Some(folder))
                        {
                            n.parent = Some(folder);
                            self.collapsed.remove(&folder);
                            self.save();
                        }
                    }
                }
                Action::Place(id, target) => {
                    if self.store.move_before(id, target) {
                        self.save();
                    }
                }
                Action::SortFolder(id) => {
                    self.store.sort_children(Some(id));
                    self.save();
                }
                Action::ToggleFavorite(id) => {
                    if let Some(n) = self.store.get_mut(id) {
                        n.favorite = !n.favorite;
                        self.save();
                    }
                }
                Action::TrustCert(id) => {
                    if let Some(n) = self.store.get_mut(id) {
                        n.trust_cert = true;
                        self.save();
                    }
                }
                Action::Duplicate(id) => {
                    if let Some(new) = self.store.duplicate(id) {
                        // The copy keeps the saved password too.
                        if let Some(pw) = keyring(id).and_then(|e| e.get_password().ok()) {
                            if let Some(e) = keyring(new) {
                                let _ = e.set_password(&pw);
                            }
                        }
                        self.selected = Some(new);
                        self.inspector = true;
                        self.save();
                    }
                }
                Action::Export => self.backup = Some(BackupDialog::new(None)),
                Action::About => self.about = true,
                Action::Trash => self.trash_open = true,
                Action::Import => {
                    let file = rfd::FileDialog::new()
                        .set_title(tr("Importar conexões"))
                        .add_filter(tr("Backup do rustyRemote"), &["rrmg"])
                        .pick_file();
                    if let Some(path) = file {
                        match std::fs::read(&path) {
                            Ok(bytes) => self.backup = Some(BackupDialog::new(Some(bytes))),
                            Err(e) => self.status = trf("Não foi possível ler o arquivo: {}", e),
                        }
                    }
                }
                Action::ToggleTheme => {
                    self.store.light_theme = !self.store.light_theme;
                    theme::set_light(ctx, self.store.light_theme);
                    style_titlebar(self.hwnd);
                    self.save();
                }
                Action::TogglePin => {
                    self.store.sidebar_unpinned = !self.store.sidebar_unpinned;
                    self.flyout = false;
                    self.save();
                }
                Action::Home => {
                    self.selected = None;
                    self.inspector = false;
                    self.focus(HOME);
                }
            }
        }
    }

    fn add(&mut self, is_folder: bool) {
        let parent = self
            .selected
            .and_then(|id| self.store.get(id))
            .and_then(|n| if n.is_folder { Some(n.id) } else { n.parent });
        let id = self.store.add(parent, is_folder);
        if let Some(p) = parent {
            self.collapsed.remove(&p);
        }
        self.selected = Some(id);
        self.inspector = true;
        self.save();
    }

    /// To the trash: passwords stay until it is emptied or the entry expires.
    fn delete(&mut self, id: u64) {
        self.store.trash(id, now());
        self.selected = None;
        self.inspector = false;
        self.save();
    }

    /// Ctrl+Tab / Ctrl+Shift+Tab switch tabs. Only while egui has the keyboard:
    /// an RDP session keeps its own keys.
    fn tab_keys(&mut self, ctx: &egui::Context) {
        use egui::{Key, Modifiers};
        // Shift first: a plain Ctrl+Tab check would also match Ctrl+Shift+Tab.
        let (prev, next) = ctx.input_mut(|i| {
            (
                i.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::Tab),
                i.consume_key(Modifiers::CTRL, Key::Tab),
            )
        });
        if !(prev || next) {
            return;
        }
        let Some(leaf_path) = self.dock.focused_leaf() else {
            return;
        };
        let Ok(leaf) = self.dock.leaf(leaf_path) else {
            return;
        };
        let (n, active) = (leaf.tabs.len(), leaf.active.0);
        if n == 0 || active >= n {
            return;
        }
        let at = |t| egui_dock::TabPath {
            surface: leaf_path.surface,
            node: leaf_path.node,
            tab: egui_dock::TabIndex(t),
        };
        let t = if next {
            (active + 1) % n
        } else {
            (active + n - 1) % n
        };
        let _ = self.dock.set_active_tab(at(t));
    }

    fn focus(&mut self, uid: u64) -> bool {
        let Some(path) = self.dock.find_tab_from(|t| t.uid == uid) else {
            return false;
        };
        let _ = self.dock.set_active_tab(path);
        self.dock.set_focused_node_and_surface(path.node_path());
        true
    }

    fn open(&mut self, ctx: &egui::Context, id: u64) {
        let Some(node) = self.store.resolved(id).filter(|n| !n.is_folder) else {
            return;
        };
        let existing = self
            .dock
            .iter_all_tabs()
            .find(|(_, t)| t.node == id)
            .map(|(_, t)| t.uid);
        if let Some(n) = self.store.get_mut(id) {
            n.last_used = now();
            self.save();
        }
        if let Some(uid) = existing {
            self.focus(uid);
            return;
        }
        self.next_tab += 1;
        let title = with_icon(node_icon(&node), &node.name);
        let tab = Tab {
            uid: self.next_tab,
            node: id,
            title,
            session: start(ctx, node),
        };
        self.dock.push_to_focused_leaf(tab);
    }

    fn open_files(&mut self, ctx: &egui::Context, id: u64) {
        let Some(node) = self
            .store
            .resolved(id)
            .filter(|n| !n.is_folder && !n.host.trim().is_empty())
        else {
            return;
        };
        // Already open: bring that window to the front.
        if let Some(w) = self.files.iter().find(|w| w.node == id) {
            ctx.move_to_top(egui::LayerId::new(egui::Order::Middle, files_id(w.uid)));
            return;
        }
        let pass = keyring(node.cred_id()).and_then(|e| e.get_password().ok());
        self.next_tab += 1;
        self.files.push(FilesWin {
            uid: self.next_tab,
            node: id,
            title: with_icon(Icon::FolderSync, &format!("{} · SFTP", node.name)),
            panel: Box::new(sftp::Panel::new(
                ctx,
                node.host.trim(),
                node.port,
                node.username.trim(),
                pass,
                node.cred_id(),
            )),
        });
    }

    /// Inline rename editor drawn in place of a row; `None` when this row is not being renamed.
    fn rename_field(&mut self, ui: &mut egui::Ui, id: u64, indent: f32) -> Option<egui::Response> {
        let (rid, buf) = self.renaming.as_mut()?;
        if *rid != id {
            return None;
        }
        let r = ui
            .horizontal(|ui| {
                ui.add_space(indent);
                ui.add(theme::text_input(buf))
            })
            .inner;
        if std::mem::take(&mut self.rename_focus) {
            r.request_focus();
        }
        // Esc also drops focus, so check it before treating lost focus as "save".
        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.renaming = None;
        } else if r.lost_focus() {
            let (id, name) = self.renaming.take()?;
            let name = name.trim().to_string();
            if !name.is_empty() {
                let icon = self.store.get(id).map(node_icon);
                if let Some(n) = self.store.get_mut(id) {
                    n.name = name.clone();
                }
                for (_, tab) in self.dock.iter_all_tabs_mut().filter(|(_, t)| t.node == id) {
                    tab.title = with_icon(icon.unwrap_or(Icon::Monitor), &name);
                }
                self.save();
            }
        }
        Some(r)
    }

    fn row(
        &mut self,
        ui: &mut egui::Ui,
        n: &Node,
        indent: f32,
        actions: &mut Vec<Action>,
    ) -> egui::Response {
        if let Some(r) = self.rename_field(ui, n.id, indent) {
            return r;
        }
        let open = n.is_folder && !self.collapsed.contains(&n.id);
        let icon = if open { Icon::FolderOpen } else { node_icon(n) };
        let selected = self.selected == Some(n.id);
        let r = theme::nav_row(ui, icon, &n.name, indent, selected);
        r.dnd_set_drag_payload(DragNode(n.id));
        if n.is_folder {
            drop_target(ui, &r, n.id, actions);
        } else {
            drop_before(ui, &r, n.id, actions);
        }
        if r.clicked() {
            actions.push(Action::Select(n.id));
        }
        // Right edge: folders show chevron + host count, hosts show protocol + online dot.
        // Pencil and "i" move left of whatever is drawn there.
        let (cy, right) = (r.rect.center().y, r.rect.right());
        let muted = theme::c().text_muted;
        let inset = if n.is_folder {
            let chevron = if open {
                Icon::ChevronDown
            } else {
                Icon::ChevronRight
            };
            let p = ui.painter();
            p.text(
                egui::pos2(right - 14.0, cy),
                egui::Align2::CENTER_CENTER,
                chevron.unicode(),
                theme::icons(14.0),
                muted,
            );
            p.text(
                egui::pos2(right - 30.0, cy),
                egui::Align2::RIGHT_CENTER,
                host_count(&self.store, n.id).to_string(),
                theme::body(theme::SIZE_SMALL),
                muted,
            );
            48.0
        } else {
            let proto = match n.protocol {
                Protocol::Rdp => "RDP",
                Protocol::Ssh => "SSH",
                Protocol::Http => "HTTP",
                Protocol::Vnc => "VNC",
            };
            ui.painter().text(
                egui::pos2(right - 22.0, cy),
                egui::Align2::RIGHT_CENTER,
                proto,
                theme::body(11.0),
                muted,
            );
            if let Some(up) = self.probe.get(n.id) {
                let (color, tip) = if up {
                    (
                        theme::c().success,
                        trf("Online: porta {} respondeu", n.target().1),
                    )
                } else {
                    (theme::c().danger, trf("Sem resposta na porta {}", n.target().1))
                };
                let center = egui::pos2(right - 12.0, cy);
                ui.painter().circle_filled(center, 4.0, color);
                let dot = egui::Rect::from_center_size(center, vec2(16.0, 16.0));
                ui.interact(dot, r.id.with("status"), egui::Sense::hover())
                    .on_hover_text(tip);
            }
            44.0
        };
        let edit_id = ui.make_persistent_id(("edit", n.id));
        if theme::row_action(
            ui,
            r.rect,
            4.0 + inset,
            edit_id,
            Icon::Pencil,
            tr("Editar"),
            selected,
        ) {
            actions.push(Action::Edit(n.id));
        }
        // Description, when there is one: an "i" left of the pencil, text in its tooltip.
        if !n.description.trim().is_empty() {
            let info_id = ui.make_persistent_id(("info", n.id));
            theme::row_info(ui, r.rect, 32.0 + inset, info_id, n.description.trim());
        }
        if r.double_clicked() && !n.is_folder {
            actions.push(Action::Open(n.id));
        }
        // Connections directly in this folder, for "Conectar todas".
        let kids: Vec<u64> = self
            .store
            .children(Some(n.id))
            .filter(|c| !c.is_folder)
            .map(|c| c.id)
            .collect();
        let cred = self.store.resolved(n.id);
        r.context_menu(|ui| {
            if n.is_folder {
                folder_add_items(ui, n.id, &kids, actions);
            }
            if !n.is_folder && ui.button(with_icon(Icon::Play, tr("Conectar"))).clicked() {
                actions.push(Action::Open(n.id));
            }
            if !n.is_folder
                && n.protocol == Protocol::Ssh
                && ui
                    .button(with_icon(Icon::FolderSync, tr("Arquivos (SFTP)")))
                    .clicked()
            {
                actions.push(Action::Files(n.id));
            }
            if !n.is_folder && n.protocol == Protocol::Rdp && !n.host.trim().is_empty() {
                let host = n.host.trim();
                ui.menu_button(
                    with_icon(Icon::FolderOpen, tr("Abrir no Explorer (SMB)")),
                    |ui| {
                        let mut go = None;
                        for share in ["C$", "D$"] {
                            if ui.button(share).clicked() {
                                go = Some(Some(share));
                            }
                        }
                        if ui.button(tr("Todos os compartilhamentos")).clicked() {
                            go = Some(None);
                        }
                        if let Some(share) = go {
                            let c = cred.clone().unwrap_or_else(|| n.clone());
                            let user = match c.domain.trim() {
                                "" => c.username.trim().to_string(),
                                d => format!(r"{d}\{}", c.username.trim()),
                            };
                            let pass = keyring(c.cred_id()).and_then(|e| e.get_password().ok());
                            smb::open(host.to_string(), user, pass, share);
                        }
                        ui.separator();
                        if ui.button(tr("Encerrar sessão SMB")).clicked() {
                            smb::close(host);
                        }
                    },
                );
            }
            if ui.button(with_icon(Icon::Pencil, tr("Editar"))).clicked() {
                actions.push(Action::Edit(n.id));
            }
            if ui
                .button(with_icon(Icon::TextCursorInput, tr("Renomear")))
                .clicked()
            {
                actions.push(Action::Rename(n.id));
            }
            if !n.is_folder {
                let (icon, label) = if n.favorite {
                    (Icon::StarOff, tr("Remover dos favoritos"))
                } else {
                    (Icon::Star, tr("Favorito"))
                };
                if ui.button(with_icon(icon, label)).clicked() {
                    actions.push(Action::ToggleFavorite(n.id));
                }
            }
            if !n.is_folder && ui.button(with_icon(Icon::Copy, tr("Duplicar"))).clicked() {
                actions.push(Action::Duplicate(n.id));
            }
            if ui.button(with_icon(Icon::Trash2, tr("Excluir"))).clicked() {
                actions.push(Action::Delete(n.id));
            }
        });
        r
    }

    fn subtree(&mut self, ui: &mut egui::Ui, parent: u64, indent: f32, actions: &mut Vec<Action>) {
        let kids: Vec<Node> = self.store.children(Some(parent)).cloned().collect();
        for n in kids {
            let r = self.row(ui, &n, indent, actions);
            if n.is_folder {
                if r.clicked() && !self.collapsed.remove(&n.id) {
                    self.collapsed.insert(n.id);
                }
                if !self.collapsed.contains(&n.id) {
                    let top = r.rect.bottom();
                    self.subtree(ui, n.id, indent + 16.0, actions);
                    // Guide line under the folder icon, down to its last row.
                    let x = r.rect.left() + 12.0 + indent + 8.0;
                    let bottom = ui.cursor().top() - ui.spacing().item_spacing.y;
                    if bottom > top {
                        ui.painter().vline(
                            x,
                            top..=bottom,
                            egui::Stroke::new(1.0, theme::c().border_strong),
                        );
                    }
                }
            }
        }
    }

    fn sidebar(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        // Editing drills into the sidebar itself; the back arrow returns to the list.
        if self.inspector && self.selected.is_some() {
            return self.inspector(ui, actions);
        }
        if !self.store.sidebar_unpinned {
            egui::Panel::bottom("sidebar-foot")
                .show_separator_line(false)
                .frame(Frame::new().inner_margin(Margin {
                    top: 6,
                    ..Margin::ZERO
                }))
                .show(ui, |ui| {
                    let (icon, label) = theme_toggle(self.store.light_theme);
                    if theme::nav_row(ui, icon, label, 0.0, false).clicked() {
                        actions.push(Action::ToggleTheme);
                    }
                });
        }
        egui::CentralPanel::default()
            .frame(Frame::new())
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(tr("Conexões")).font(theme::semibold(theme::SIZE_TITLE)),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        let (pin_icon, pin_label) = if self.store.sidebar_unpinned {
                            (Icon::Pin, tr("Fixar menu"))
                        } else {
                            (Icon::PinOff, tr("Recolher menu"))
                        };
                        let more =
                            theme::icon_button(ui, Icon::EllipsisVertical, tr("Mais opções"));
                        egui::Popup::menu(&more).show(|ui| {
                            if ui
                                .button(with_icon(Icon::Upload, tr("Exportar conexões…")))
                                .clicked()
                            {
                                actions.push(Action::Export);
                            }
                            if ui
                                .button(with_icon(Icon::Download, tr("Importar conexões…")))
                                .clicked()
                            {
                                actions.push(Action::Import);
                            }
                            if ui
                                .button(with_icon(Icon::Trash2, tr("Excluídos recentemente")))
                                .clicked()
                            {
                                actions.push(Action::Trash);
                            }
                            ui.separator();
                            if ui
                                .button(with_icon(Icon::Info, tr("Sobre o rustyRemote")))
                                .clicked()
                            {
                                actions.push(Action::About);
                            }
                        });
                        if theme::icon_button(ui, pin_icon, pin_label).clicked() {
                            actions.push(Action::TogglePin);
                        }
                        if theme::icon_button(ui, Icon::FolderPlus, tr("Nova pasta")).clicked() {
                            actions.push(Action::New { folder: true });
                        }
                        let folders: Vec<u64> = self
                            .store
                            .nodes
                            .iter()
                            // A top-level folder holding subfolders stays open, so the
                            // collapsed list still shows its folders (like mRemoteNG's root).
                            .filter(|n| {
                                n.is_folder
                                    && (n.parent.is_some()
                                        || !self.store.children(Some(n.id)).any(|c| c.is_folder))
                            })
                            .map(|n| n.id)
                            .collect();
                        if !folders.is_empty() {
                            let any_open = folders.iter().any(|id| !self.collapsed.contains(id));
                            let (icon, label) = if any_open {
                                (Icon::ChevronsDownUp, tr("Recolher todas as pastas"))
                            } else {
                                (Icon::ChevronsUpDown, tr("Expandir todas as pastas"))
                            };
                            if theme::icon_button(ui, icon, label).clicked() {
                                self.collapsed.retain(|k| *k == FAVORITES);
                                if any_open {
                                    self.collapsed.extend(folders);
                                }
                            }
                        }
                        if theme::icon_button(ui, Icon::Plus, tr("Nova conexão")).clicked() {
                            actions.push(Action::New { folder: false });
                        }
                    });
                });
                ui.add_space(6.0);
                ui.add(
                    theme::text_input(&mut self.search)
                        .hint_text(with_icon(Icon::Search, tr("Pesquisar conexões"))),
                );
                ui.add_space(8.0);
                let home_active = self
                    .dock
                    .find_active_focused()
                    .is_some_and(|(_, t)| t.uid == HOME);
                if theme::nav_row(
                    ui,
                    Icon::House,
                    tr("Início"),
                    0.0,
                    home_active && self.selected.is_none(),
                )
                .clicked()
                {
                    actions.push(Action::Home);
                }
                egui::ScrollArea::vertical()
                    .auto_shrink(false)
                    .show(ui, |ui| {
                        let q = self.search.trim().to_lowercase();
                        if !q.is_empty() {
                            let hits: Vec<Node> = self
                                .store
                                .nodes
                                .iter()
                                .filter(|n| {
                                    !n.is_folder
                                        && (n.name.to_lowercase().contains(&q)
                                            || n.host.to_lowercase().contains(&q)
                                            || n.parent.is_some_and(|p| {
                                                self.store
                                                    .folder_path(p)
                                                    .to_lowercase()
                                                    .contains(&q)
                                            }))
                                })
                                .cloned()
                                .collect();
                            if hits.is_empty() {
                                ui.add_space(12.0);
                                ui.label(
                                    RichText::new(trf(
                                        "Nada encontrado para “{}”.",
                                        self.search.trim(),
                                    ))
                                    .color(theme::c().text_muted),
                                );
                            }
                            for n in &hits {
                                self.row(ui, n, 0.0, actions);
                            }
                            return;
                        }
                        let favs: Vec<Node> = self
                            .store
                            .nodes
                            .iter()
                            .filter(|n| n.favorite && !n.is_folder)
                            .cloned()
                            .collect();
                        if !favs.is_empty() {
                            // Key 0 is never a node id, so it holds the "Favoritos" collapsed state.
                            let open = !self.collapsed.contains(&FAVORITES);
                            if theme::section_label(ui, tr("Favoritos"), open).clicked()
                                && !self.collapsed.remove(&FAVORITES)
                            {
                                self.collapsed.insert(FAVORITES);
                            }
                            if open {
                                // Own id scope: these rows repeat nodes that also appear in the tree.
                                ui.push_id("favorites", |ui| {
                                    for n in &favs {
                                        self.row(ui, n, 0.0, actions);
                                    }
                                });
                            }
                        }
                        let roots: Vec<Node> = self.store.children(None).cloned().collect();
                        for n in roots.iter().filter(|n| !n.is_folder) {
                            self.row(ui, n, 0.0, actions);
                        }
                        for f in roots.iter().filter(|n| n.is_folder) {
                            let open = !self.collapsed.contains(&f.id);
                            if self.rename_field(ui, f.id, 0.0).is_some() {
                                if open {
                                    self.subtree(ui, f.id, 0.0, actions);
                                }
                                continue;
                            }
                            let r = theme::section_label(ui, &f.name, open);
                            r.dnd_set_drag_payload(DragNode(f.id));
                            drop_target(ui, &r, f.id, actions);
                            if r.clicked() && !self.collapsed.remove(&f.id) {
                                self.collapsed.insert(f.id);
                            }
                            ui.painter().text(
                                egui::pos2(r.rect.right() - 30.0, r.rect.center().y),
                                egui::Align2::RIGHT_CENTER,
                                host_count(&self.store, f.id).to_string(),
                                theme::body(theme::SIZE_SMALL),
                                theme::c().text_muted,
                            );
                            let edit_id = ui.make_persistent_id(("edit", f.id));
                            if theme::row_action(
                                ui,
                                r.rect,
                                46.0,
                                edit_id,
                                Icon::Pencil,
                                tr("Editar pasta"),
                                false,
                            ) {
                                actions.push(Action::Edit(f.id));
                            }
                            let kids: Vec<u64> = self
                                .store
                                .children(Some(f.id))
                                .filter(|c| !c.is_folder)
                                .map(|c| c.id)
                                .collect();
                            r.context_menu(|ui| {
                                folder_add_items(ui, f.id, &kids, actions);
                                if ui
                                    .button(with_icon(Icon::Pencil, tr("Editar pasta")))
                                    .clicked()
                                {
                                    actions.push(Action::Edit(f.id));
                                }
                                if ui
                                    .button(with_icon(Icon::TextCursorInput, tr("Renomear")))
                                    .clicked()
                                {
                                    actions.push(Action::Rename(f.id));
                                }
                                if ui
                                    .button(with_icon(Icon::Trash2, tr("Excluir pasta")))
                                    .clicked()
                                {
                                    actions.push(Action::Delete(f.id));
                                }
                            });
                            if open {
                                self.subtree(ui, f.id, 0.0, actions);
                            }
                        }
                    });
            });
    }

    fn inspector(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        let Some(id) = self.selected else { return };
        if self.pw_for != Some(id) {
            self.pw_for = Some(id);
            self.pw_buf = keyring(id)
                .and_then(|e| e.get_password().ok())
                .unwrap_or_default();
            self.port_buf = self
                .store
                .get(id)
                .map(|n| n.port.to_string())
                .unwrap_or_default();
        }
        // Folders this node may live in: never itself or one of its own sub-folders.
        let folders: Vec<(Option<u64>, String)> =
            std::iter::once((None, tr("Sem pasta").to_string()))
                .chain(
                    self.store
                        .nodes
                        .iter()
                        .filter(|f| f.is_folder && !self.store.is_within(f.id, id))
                        .map(|f| (Some(f.id), self.store.folder_path(f.id))),
                )
                .collect();
        // Folder above with a user: what "Usar credenciais da pasta" would use.
        let cred_from = self
            .store
            .get(id)
            .and_then(|n| n.parent)
            .and_then(|p| self.store.cred_folder(p))
            .map(|f| f.name.clone());
        let Some(n) = self.store.get_mut(id) else {
            return;
        };
        let mut changed = false;
        let mut pw_commit = false;

        egui::Panel::bottom("inspector-actions")
            .show_separator_line(false)
            .frame(Frame::new().fill(theme::c().base).inner_margin(Margin {
                top: 12,
                ..Margin::ZERO
            }))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let gap = ui.spacing().item_spacing.x;
                    let w = ui.available_width() - theme::CONTROL_H - gap;
                    if n.is_folder {
                        if theme::secondary_button_w(
                            ui,
                            Some(Icon::Trash2),
                            tr("Excluir pasta"),
                            ui.available_width(),
                        )
                        .clicked()
                        {
                            actions.push(Action::Delete(id));
                        }
                    } else {
                        if theme::primary_button_w(ui, Some(Icon::Play), tr("Conectar"), w)
                            .clicked()
                        {
                            actions.push(Action::Open(id));
                        }
                        if theme::icon_button(ui, Icon::Trash2, tr("Excluir conexão")).clicked() {
                            actions.push(Action::Delete(id));
                        }
                    }
                });
            });

        egui::CentralPanel::default().frame(Frame::new()).show(ui, |ui| {
            ui.horizontal(|ui| {
                if theme::icon_button(ui, Icon::ArrowLeft, tr("Voltar (Esc)")).clicked() {
                    self.inspector = false;
                }
                let title = match (n.is_folder, n.protocol) {
                    (true, _) => tr("Editar pasta"),
                    (_, Protocol::Rdp) => tr("Editar conexão RDP"),
                    (_, Protocol::Ssh) => tr("Editar conexão SSH"),
                    (_, Protocol::Http) => tr("Editar página web"),
                    (_, Protocol::Vnc) => tr("Editar conexão VNC"),
                };
                ui.label(RichText::new(title).font(theme::semibold(theme::SIZE_TITLE)));
            });
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                // Inset so labels and focus rings do not touch the sidebar edge; the wider right
                // inset keeps the scroll bar (it floats over content) off the fields.
                Frame::new().inner_margin(Margin { left: 4, right: 14, top: 0, bottom: 0 }).show(ui, |ui| {
                    theme::group_title(ui, tr("Geral"));
                    theme::field(ui, tr("Nome"), |ui| changed |= ui.add(theme::text_input(&mut n.name)).changed());
                    theme::field(ui, tr("Pasta"), |ui| {
                        let current = folders.iter().find(|(p, _)| *p == n.parent).map_or(tr("Sem pasta"), |(_, s)| s.as_str());
                        egui::ComboBox::from_id_salt("parent")
                            .width(ui.available_width())
                            .selected_text(current)
                            .show_ui(ui, |ui| {
                                for (p, name) in &folders {
                                    changed |= ui.selectable_value(&mut n.parent, *p, name).changed();
                                }
                            });
                    });
                    if !n.is_folder && !n.protocol.is_web() {
                        theme::field(ui, tr("Sistema operacional"), |ui| {
                            let cur = (n.os == Os::Linux) as usize;
                            if let Some(i) = theme::segmented(ui, &["Windows", "Linux"], cur).filter(|&i| i != cur) {
                                n.os = if i == 0 { Os::Windows } else { Os::Linux };
                                changed = true;
                            }
                        });
                    }
                    theme::field(ui, tr("Descrição"), |ui| {
                        changed |= ui.add(theme::text_input(&mut n.description).hint_text(tr("Opcional"))).changed()
                    });
                    if n.is_folder {
                        theme::group_title(ui, tr("Credenciais da pasta"));
                        theme::field(ui, tr("Usuário"), |ui| changed |= ui.add(theme::text_input(&mut n.username)).changed());
                        theme::field(ui, tr("Domínio"), |ui| {
                            changed |= ui.add(theme::text_input(&mut n.domain).hint_text(tr("Opcional"))).changed()
                        });
                        theme::field(ui, tr("Senha"), |ui| {
                            pw_commit = ui.add(theme::text_input(&mut self.pw_buf).password(true)).lost_focus();
                        });
                        ui.label(
                            RichText::new(tr("Conexões desta pasta e das subpastas podem usar estes dados: ligue “Usar credenciais da pasta” nelas. A senha fica no Gerenciador de Credenciais do Windows."))
                                .font(theme::body(theme::SIZE_SMALL))
                                .color(theme::c().text_muted),
                        );
                        return;
                    }

                    theme::group_title(ui, tr("Conexão"));
                    theme::field(ui, tr("Protocolo"), |ui| {
                        const ALL: [Protocol; 4] = [Protocol::Rdp, Protocol::Ssh, Protocol::Vnc, Protocol::Http];
                        let cur = ALL.iter().position(|&p| p == n.protocol).unwrap_or(0);
                        if let Some(i) = theme::segmented(ui, &["RDP", "SSH", "VNC", "HTTP"], cur).filter(|&i| i != cur) {
                            let before = n.protocol;
                            n.protocol = ALL[i];
                            if n.port == before.default_port() {
                                n.port = n.protocol.default_port();
                                self.port_buf = n.port.to_string();
                            }
                            changed = true;
                        }
                    });
                    if n.protocol.is_web() {
                        theme::field(ui, tr("Endereço"), |ui| {
                            changed |= ui
                                .add(theme::text_input(&mut n.host).hint_text("https://10.0.0.5:8443"))
                                .changed()
                        });
                    } else {
                        ui.horizontal_top(|ui| {
                            let port_w = 84.0;
                            let host_w = ui.available_width() - port_w - ui.spacing().item_spacing.x;
                            ui.vertical(|ui| {
                                ui.set_width(host_w);
                                theme::field(ui, tr("Host ou IP"), |ui| {
                                    changed |= ui.add(theme::text_input(&mut n.host).hint_text("10.0.0.5")).changed()
                                });
                            });
                            ui.vertical(|ui| {
                                ui.set_width(port_w);
                                theme::field(ui, tr("Porta"), |ui| {
                                    if ui.add(theme::text_input(&mut self.port_buf)).changed() {
                                        if let Some(p) = self.port_buf.trim().parse::<u16>().ok().filter(|&p| p > 0) {
                                            n.port = p;
                                            changed = true;
                                        }
                                    }
                                });
                            });
                        });
                        if self.port_buf.trim().parse::<u16>().ok().filter(|&p| p > 0).is_none() {
                            ui.label(
                                RichText::new(trf("Porta inválida: use 1 a 65535. Mantida em {}.", n.port))
                                    .font(theme::body(theme::SIZE_SMALL))
                                    .color(theme::c().danger),
                            );
                        }
                    }

                    if n.protocol.is_web() {
                        ui.label(
                            RichText::new(trf("Abre {} numa aba do rustyRemote.", n.url()))
                                .font(theme::body(theme::SIZE_SMALL))
                                .color(theme::c().text_muted),
                        );
                        return;
                    }
                    theme::group_title(ui, tr("Credenciais"));
                    if let Some(folder) = &cred_from {
                        changed |= theme::toggle(
                            ui,
                            tr("Usar credenciais da pasta"),
                            &trf("Usuário, domínio e senha vêm da pasta {}.", folder),
                            &mut n.inherit,
                        );
                    }
                    if !(n.inherit && cred_from.is_some()) {
                    theme::field(ui, tr("Usuário"), |ui| {
                        let hint = if n.protocol == Protocol::Vnc { tr("Só para Mac") } else { "" };
                        changed |= ui.add(theme::text_input(&mut n.username).hint_text(hint)).changed()
                    });
                    match n.protocol {
                        Protocol::Rdp => {
                            theme::field(ui, tr("Domínio"), |ui| {
                                changed |= ui.add(theme::text_input(&mut n.domain).hint_text(tr("Opcional"))).changed()
                            });
                        }
                        _ => {}
                    }
                    theme::field(ui, tr("Senha"), |ui| {
                        pw_commit = ui.add(theme::text_input(&mut self.pw_buf).password(true)).lost_focus();
                    });
                    let pw_hint = match n.protocol {
                        Protocol::Rdp => tr("A senha fica no Gerenciador de Credenciais do Windows, não no arquivo."),
                        Protocol::Vnc => tr("Senha do servidor VNC. Fica no Gerenciador de Credenciais do Windows."),
                        _ => {
                            tr("Digitada automaticamente quando o SSH pedir (uma vez). Fica no Gerenciador de Credenciais do Windows.")
                        }
                    };
                    ui.label(
                        RichText::new(pw_hint)
                            .font(theme::body(theme::SIZE_SMALL))
                            .color(theme::c().text_muted),
                    );
                    }

                    if n.protocol == Protocol::Rdp {
                        theme::group_title(ui, tr("Recursos"));
                        let o = &mut n.rdp;
                        changed |= theme::toggle(
                            ui,
                            tr("Área de transferência"),
                            tr("Copie e cole texto e arquivos entre este PC e a sessão (Ctrl+C / Ctrl+V)."),
                            &mut o.clipboard,
                        );
                        changed |= theme::toggle(
                            ui,
                            tr("Unidades de disco"),
                            tr("Seus discos aparecem em Este Computador, na sessão remota."),
                            &mut o.drives,
                        );
                        changed |= theme::toggle(
                            ui,
                            tr("Combinações de teclas"),
                            tr("Alt+Tab, Win e outros atalhos vão para a sessão remota."),
                            &mut o.key_combos,
                        );
                        changed |= theme::toggle(
                            ui,
                            tr("Impressoras"),
                            tr("Imprima nas impressoras deste computador."),
                            &mut o.printers,
                        );
                        changed |= theme::toggle(
                            ui,
                            tr("Sessão de console"),
                            tr("Entra na sessão de console do servidor (administração)."),
                            &mut o.console,
                        );
                        ui.add_space(6.0);
                        theme::field(ui, tr("Sons"), |ui| {
                            let cur = o.sound as usize;
                            if let Some(i) = theme::segmented(ui, &[tr("Neste PC"), tr("No remoto"), tr("Desligado")], cur)
                                .filter(|&i| i != cur)
                            {
                                o.sound = [Sound::Local, Sound::Remote, Sound::Off][i];
                                changed = true;
                            }
                        });
                        ui.add_space(6.0);
                        theme::field(ui, tr("Qualidade"), |ui| {
                            let cur = o.quality as usize;
                            if let Some(i) =
                                theme::segmented(ui, &[tr("Automática"), tr("Velocidade"), tr("Qualidade")], cur)
                                    .filter(|&i| i != cur)
                            {
                                o.quality = [Quality::Auto, Quality::Speed, Quality::Best][i];
                                changed = true;
                            }
                        });
                        ui.label(
                            RichText::new(tr("Mudanças valem na próxima conexão."))
                                .font(theme::body(theme::SIZE_SMALL))
                                .color(theme::c().text_muted),
                        );
                    }
                });
            });
        });

        if pw_commit {
            if let Some(e) = keyring(id) {
                let r = if self.pw_buf.is_empty() {
                    e.delete_credential().or(Ok(()))
                } else {
                    e.set_password(&self.pw_buf)
                };
                if let Err(e) = r {
                    self.status = trf("A senha não foi salva: {}", e);
                }
            }
        }
        if changed {
            self.save();
        }
    }
}

/// Floating update notice at the bottom once an update is downloaded. RDP sessions get a hole cut
/// where it sits (see `Viewer::holes`), so it shows over them too. Returns its rect.
/// Restarts only when the user clicks "Reiniciar".
fn update_toast(
    ctx: &egui::Context,
    updater: &update::Updater,
    status: &mut String,
) -> Option<egui::Rect> {
    let update::State::Installed(v) = updater.state() else {
        return None;
    };
    let later = egui::Id::new("update_later");
    if ctx.data(|d| d.get_temp::<bool>(later).unwrap_or(false)) {
        return None;
    }
    let c = theme::c();
    let area = egui::Area::new(egui::Id::new("update_toast"))
        .order(egui::Order::Foreground)
        .anchor(egui::Align2::CENTER_BOTTOM, egui::vec2(0.0, -28.0))
        .show(ctx, |ui| {
            Frame::new()
                .fill(c.card)
                .stroke(Stroke::new(1.0, c.danger))
                .corner_radius(theme::RADIUS)
                .inner_margin(Margin::symmetric(14, 10))
                .shadow(egui::epaint::Shadow {
                    offset: [0, 4],
                    blur: 16,
                    spread: 0,
                    color: egui::Color32::from_black_alpha(40),
                })
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(Icon::TriangleAlert.unicode().to_string())
                                .font(theme::icons(18.0))
                                .color(c.danger),
                        );
                        ui.vertical(|ui| {
                            ui.label(
                                RichText::new(trf("Atualização disponível: rustyRemote {}", v))
                                    .strong()
                                    .color(c.text),
                            );
                            ui.label(
                                RichText::new(tr("Reinicie para usar a versão nova."))
                                    .small()
                                    .color(c.text_muted),
                            );
                        });
                        ui.add_space(24.0);
                        let clicked = theme::primary_button(ui, None, tr("Reiniciar"))
                            .on_hover_text(tr("Fecha as sessões abertas e abre a versão nova."))
                            .clicked();
                        if theme::secondary_button(ui, None, tr("Mais tarde")).clicked() {
                            ui.data_mut(|d| d.insert_temp(later, true));
                        }
                        if clicked {
                            // On success Velopack exits this process and starts the new version.
                            if let Err(e) = updater.restart() {
                                *status = e;
                            }
                        }
                    });
                });
        });
    Some(area.response.rect)
}

impl App {
    /// Ctrl+K: type part of a name, address or folder, pick with the arrows, Enter connects.
    fn palette_ui(&mut self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        let Some((query, sel)) = &mut self.palette else { return };
        let q = query.trim().to_lowercase();
        let store = &self.store;
        let mut hits: Vec<(&Node, String)> = store
            .nodes
            .iter()
            .filter(|n| !n.is_folder)
            .map(|n| (n, n.parent.map(|p| store.folder_path(p)).unwrap_or_default()))
            .filter(|(n, f)| q.is_empty() || [&n.name, &n.host, f].iter().any(|s| s.to_lowercase().contains(&q)))
            .collect();
        // Names that start with the text first, then the most recently used.
        hits.sort_by_key(|(n, _)| (!n.name.to_lowercase().starts_with(&q), std::cmp::Reverse(n.last_used)));
        let (up, down, enter, esc) = ctx.input_mut(|i| {
            use egui::{Key, Modifiers as M};
            (
                i.consume_key(M::NONE, Key::ArrowUp),
                i.consume_key(M::NONE, Key::ArrowDown),
                i.consume_key(M::NONE, Key::Enter),
                i.consume_key(M::NONE, Key::Escape),
            )
        });
        let n = hits.len();
        if n > 0 {
            *sel = if down { (*sel + 1) % n } else if up { (*sel + n - 1) % n } else { (*sel).min(n - 1) };
        }
        let mut pick = enter.then(|| hits.get(*sel).map(|(n, _)| n.id)).flatten();
        let c = theme::c();
        let area = egui::Modal::default_area(egui::Id::new("palette")).anchor(egui::Align2::CENTER_TOP, vec2(0.0, 90.0));
        let resp = egui::Modal::new(egui::Id::new("palette")).area(area).show(ctx, |ui| {
            ui.set_width(640.0);
            let r = ui.add(
                theme::text_input(query)
                    .hint_text(tr("Buscar conexão por nome, endereço ou pasta"))
                    .desired_width(f32::INFINITY),
            );
            r.request_focus();
            ui.add_space(6.0);
            if hits.is_empty() {
                ui.label(RichText::new(tr("Nada encontrado")).color(c.text_muted));
            }
            egui::ScrollArea::vertical().max_height(420.0).min_scrolled_height(0.0).show(ui, |ui| {
                for (i, (node, folder)) in hits.iter().enumerate() {
                    let (row, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), egui::Sense::click());
                    let on = i == *sel;
                    if on {
                        ui.painter().rect_filled(row, theme::RADIUS, c.row_selected);
                        if down || up {
                            ui.scroll_to_rect(row, None);
                        }
                    } else if resp.hovered() {
                        ui.painter().rect_filled(row, theme::RADIUS, c.row_hover);
                    }
                    if resp.clicked() {
                        pick = Some(node.id);
                    }
                    let p = ui.painter();
                    let y = row.center().y;
                    let small = theme::body(theme::SIZE_SMALL);
                    let badge = match node.protocol {
                        Protocol::Rdp => "RDP",
                        Protocol::Ssh => "SSH",
                        Protocol::Http => "HTTP",
                        Protocol::Vnc => "VNC",
                    };
                    p.text(egui::pos2(row.left() + 12.0, y), egui::Align2::LEFT_CENTER, badge, small.clone(), c.text_muted);
                    let name = p.text(
                        egui::pos2(row.left() + 70.0, y),
                        egui::Align2::LEFT_CENTER,
                        &node.name,
                        theme::body(theme::SIZE_BODY),
                        c.text,
                    );
                    p.text(egui::pos2(name.right() + 10.0, y), egui::Align2::LEFT_CENTER, folder, small.clone(), c.text_muted);
                    let host = p.text(egui::pos2(row.right() - 12.0, y), egui::Align2::RIGHT_CENTER, &node.host, small, c.text_muted);
                    if let Some(up) = self.probe.get(node.id) {
                        let dot = if up { c.success } else { c.danger };
                        p.circle_filled(egui::pos2(host.left() - 10.0, y), 4.0, dot);
                    }
                }
            });
        });
        if let Some(id) = pick {
            actions.push(Action::Open(id));
            self.palette = None;
        } else if esc || resp.should_close() {
            self.palette = None;
        }
    }

    fn trash_dialog(&mut self, ctx: &egui::Context) {
        if !self.trash_open {
            return;
        }
        let t_now = now();
        let q = self.trash_query.trim().to_lowercase();
        // (index, restore?) picked this frame.
        let mut pick: Option<(usize, bool)> = None;
        let (mut close, mut purge_all) = (false, false);
        let link = |ui: &mut egui::Ui, text: &str, color: Color32| {
            ui.add(egui::Button::new(RichText::new(text).color(color)).frame_when_inactive(false))
                .clicked()
        };
        egui::Modal::new(egui::Id::new("trash-dialog")).show(ctx, |ui| {
            ui.set_width(760.0);
            ui.label(RichText::new(tr("Excluídos recentemente")).font(theme::semibold(theme::SIZE_TITLE)));
            ui.label(
                RichText::new(trf(
                    "Conexões e pastas excluídas ficam aqui por {} dias. O que é restaurado volta para a pasta, com senha e configurações.",
                    model::TRASH_DAYS,
                ))
                .color(theme::c().text_muted),
            );
            ui.add_space(8.0);
            ui.add(
                theme::text_input(&mut self.trash_query)
                    .hint_text(tr("Buscar nome, endereço ou pasta"))
                    .desired_width(360.0),
            );
            ui.add_space(8.0);
            if self.store.trash.is_empty() {
                ui.label(RichText::new(tr("Nada foi excluído.")).color(theme::c().text_muted));
            } else {
                egui::ScrollArea::vertical().max_height(380.0).min_scrolled_height(0.0).show(ui, |ui| {
                    egui::Grid::new("trash-grid").num_columns(6).striped(true).spacing([18.0, 8.0]).show(ui, |ui| {
                        for h in [tr("Nome"), tr("Endereço"), tr("Pasta"), tr("Excluído")] {
                            ui.label(RichText::new(h).color(theme::c().text_muted));
                        }
                        ui.end_row();
                        for (i, t) in self.store.trash.iter().enumerate() {
                            let Some(n) = t.node() else { continue };
                            let addr = if n.is_folder {
                                trf("{} conexões", t.nodes.iter().filter(|c| !c.is_folder).count())
                            } else {
                                n.host.clone()
                            };
                            let folder = if t.folder.is_empty() { tr("(raiz)").to_string() } else { t.folder.clone() };
                            if !q.is_empty() && ![&n.name, &addr, &folder].iter().any(|s| s.to_lowercase().contains(&q)) {
                                continue;
                            }
                            ui.label(with_icon(node_icon(n), &n.name));
                            ui.label(&addr);
                            ui.add(egui::Label::new(&folder).truncate());
                            let left = (model::TRASH_DAYS * 86_400).saturating_sub(t_now.saturating_sub(t.deleted)).div_ceil(86_400);
                            ui.vertical(|ui| {
                                ui.label(date(t.deleted));
                                ui.label(
                                    RichText::new(trf("{} dias restantes", left))
                                        .font(theme::body(theme::SIZE_SMALL))
                                        .color(theme::c().text_muted),
                                );
                            });
                            ui.horizontal(|ui| {
                                if link(ui, tr("Restaurar"), theme::c().accent) {
                                    pick = Some((i, true));
                                }
                                if link(ui, tr("Excluir definitivamente"), theme::c().danger) {
                                    pick = Some((i, false));
                                }
                            });
                            ui.end_row();
                        }
                    });
                });
            }
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                if !self.store.trash.is_empty() {
                    let label = if self.trash_all { tr("Clique de novo para excluir tudo") } else { tr("Excluir tudo definitivamente") };
                    if link(ui, label, theme::c().danger) {
                        purge_all = self.trash_all;
                        self.trash_all = true;
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    close = theme::secondary_button(ui, None, tr("Fechar")).clicked()
                        || ui.input(|i| i.key_pressed(egui::Key::Escape));
                });
            });
        });
        match pick {
            Some((i, true)) => {
                self.store.restore(i);
                self.save();
            }
            Some((i, false)) => {
                let t = self.store.trash.remove(i);
                forget_passwords(&t.ids());
                self.save();
            }
            None => {}
        }
        if purge_all {
            let ids: Vec<u64> = self.store.trash.drain(..).flat_map(|t| t.ids()).collect();
            forget_passwords(&ids);
            self.trash_all = false;
            self.save();
        }
        if close {
            self.trash_open = false;
            self.trash_all = false;
        }
    }

    fn about_dialog(&mut self, ctx: &egui::Context) {
        if !self.about {
            return;
        }
        let mut close = false;
        egui::Modal::new(egui::Id::unique("about-dialog")).show(ctx, |ui| {
            ui.set_width(380.0);
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(Icon::MonitorSmartphone.unicode().to_string())
                        .font(theme::icons(28.0))
                        .color(theme::c().accent),
                );
                ui.vertical(|ui| {
                    ui.label(RichText::new("rustyRemote").font(theme::semibold(theme::SIZE_TITLE)));
                    ui.label(
                        RichText::new(trf("Versão {}", update::VERSION)).color(theme::c().text_muted),
                    );
                });
            });
            ui.add_space(8.0);
            ui.label(
                RichText::new(tr("Conexões RDP, SSH, VNC e web em abas, feito em Rust + egui."))
                    .color(theme::c().text_muted),
            );
            ui.hyperlink_to(
                format!("github.com/{}", update::REPO),
                format!("https://github.com/{}", update::REPO),
            );
            theme::group_title(ui, tr("Idioma"));
            let cur = i18n::english() as usize;
            if let Some(i) = theme::segmented(ui, &["Português", "English"], cur).filter(|&i| i != cur) {
                self.store.english = Some(i == 1);
                i18n::set_english(self.store.english);
                self.save();
            }
            theme::group_title(ui, tr("Atualizações"));
            let mut auto = !self.store.auto_update_off;
            if theme::toggle(
                ui,
                tr("Atualizar automaticamente"),
                tr("Ao abrir, consulta o GitHub e instala a versão nova sozinho. Ela vale na próxima vez que o app abrir."),
                &mut auto,
            ) {
                self.store.auto_update_off = !auto;
                self.save();
            }
            let status = match self.updater.state() {
                update::State::Checking => tr("Verificando e baixando…").to_string(),
                update::State::UpToDate => tr("Você está na versão mais recente.").to_string(),
                update::State::Failed(e) => e,
                update::State::Installed(v) => trf("Versão {} baixada.", v),
                update::State::Idle => String::new(),
            };
            if !status.is_empty() {
                ui.label(RichText::new(status).color(theme::c().text_muted));
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if matches!(self.updater.state(), update::State::Installed(_)) {
                    if theme::primary_button(ui, Some(Icon::RefreshCw), tr("Reiniciar"))
                        .on_hover_text(tr("Fecha as sessões abertas e abre a versão nova."))
                        .clicked()
                    {
                        // On success Velopack exits this process and starts the new version.
                        if let Err(e) = self.updater.restart() {
                            self.status = e;
                        }
                    }
                } else if theme::secondary_button(ui, Some(Icon::RefreshCw), tr("Verificar agora")).clicked() {
                    self.updater.check(ctx);
                }
                close = theme::secondary_button(ui, None, tr("Fechar")).clicked()
                    || ui.input(|i| i.key_pressed(egui::Key::Escape));
            });
        });
        if close {
            self.about = false;
        }
    }
}

/// Drag-and-drop payload: the id of the sidebar node being dragged.
struct DragNode(u64);

/// Makes a folder row accept dropped nodes: accent outline while hovering, `Move` on release.
fn drop_target(ui: &egui::Ui, r: &egui::Response, folder: u64, actions: &mut Vec<Action>) {
    if r.dnd_hover_payload::<DragNode>().is_some() {
        ui.painter().rect_stroke(
            r.rect,
            theme::RADIUS,
            Stroke::new(1.5, theme::c().accent),
            egui::StrokeKind::Inside,
        );
    }
    if let Some(d) = r.dnd_release_payload::<DragNode>() {
        actions.push(Action::Move(d.0, folder));
    }
}

/// Makes a connection row accept dropped nodes: accent line on its top edge, `Place` on release.
fn drop_before(ui: &egui::Ui, r: &egui::Response, target: u64, actions: &mut Vec<Action>) {
    if r.dnd_hover_payload::<DragNode>()
        .is_some_and(|d| d.0 != target)
    {
        let y = r.rect.top();
        ui.painter()
            .hline(r.rect.x_range(), y, Stroke::new(2.0, theme::c().accent));
    }
    if let Some(d) = r.dnd_release_payload::<DragNode>() {
        actions.push(Action::Place(d.0, target));
    }
}

/// "New connection/folder" and "sort" entries of a folder's context menu, followed by a separator.
/// `kids`: connections directly in the folder, for "Conectar todas".
fn folder_add_items(ui: &mut egui::Ui, folder: u64, kids: &[u64], actions: &mut Vec<Action>) {
    // `add` places the new node under the selected folder, so select it first.
    if ui
        .button(with_icon(Icon::Plus, tr("Nova conexão")))
        .clicked()
    {
        actions.extend([Action::Select(folder), Action::New { folder: false }]);
    }
    if ui
        .button(with_icon(Icon::FolderPlus, tr("Nova pasta")))
        .clicked()
    {
        actions.extend([Action::Select(folder), Action::New { folder: true }]);
    }
    if ui
        .button(with_icon(Icon::ArrowDownAZ, tr("Ordenar A–Z")))
        .clicked()
    {
        actions.push(Action::SortFolder(folder));
    }
    ui.separator();
    if !kids.is_empty()
        && ui
            .button(with_icon(
                Icon::Play,
                &trf("Conectar todas ({})", kids.len()),
            ))
            .clicked()
    {
        actions.extend(kids.iter().map(|&id| Action::Open(id)));
    }
}

/// Password dialog for export (`file` = None) or import (`file` = the chosen backup's bytes).
struct BackupDialog {
    file: Option<Vec<u8>>,
    pw: String,
    pw2: String,
    error: String,
}

impl BackupDialog {
    fn new(file: Option<Vec<u8>>) -> Self {
        Self {
            file,
            pw: String::new(),
            pw2: String::new(),
            error: String::new(),
        }
    }
}

impl App {
    fn backup_dialog(&mut self, ctx: &egui::Context) {
        let Some(d) = self.backup.as_mut() else {
            return;
        };
        let export = d.file.is_none();
        let mut go = false;
        let mut cancel = false;
        egui::Modal::new(egui::Id::unique("backup-dialog")).show(ctx, |ui| {
            ui.set_width(380.0);
            let title = if export { tr("Exportar conexões") } else { tr("Importar conexões") };
            ui.label(RichText::new(title).font(theme::semibold(theme::SIZE_TITLE)));
            let body = if export {
                tr("O arquivo leva as conexões e as senhas, criptografado com a senha abaixo. Guarde a senha: sem ela o arquivo não abre.")
            } else {
                tr("Digite a senha usada na exportação. As conexões entram como novas, nada existente é alterado.")
            };
            ui.label(RichText::new(body).color(theme::c().text_muted));
            ui.add_space(10.0);
            let first = theme::field(ui, tr("Senha do arquivo"), |ui| ui.add(theme::text_input(&mut d.pw).password(true)));
            if ui.memory(|m| m.focused().is_none()) {
                first.request_focus();
            }
            if export {
                theme::field(ui, tr("Confirmar senha"), |ui| ui.add(theme::text_input(&mut d.pw2).password(true)));
            }
            if !d.error.is_empty() {
                ui.label(RichText::new(&d.error).color(theme::c().danger));
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let label = if export { tr("Exportar…") } else { tr("Importar") };
                let icon = if export { Icon::Upload } else { Icon::Download };
                go = theme::primary_button(ui, Some(icon), label).clicked()
                    || ui.input(|i| i.key_pressed(egui::Key::Enter));
                cancel = theme::secondary_button(ui, None, tr("Cancelar")).clicked()
                    || ui.input(|i| i.key_pressed(egui::Key::Escape));
            });
        });
        if cancel {
            self.backup = None;
        } else if go {
            let result = if export { self.export() } else { self.import() };
            match result {
                Ok(Some(msg)) => {
                    self.notice = msg;
                    self.backup = None;
                }
                // Save dialog cancelled: keep the password dialog open.
                Ok(None) => {}
                Err(e) => {
                    if let Some(d) = self.backup.as_mut() {
                        d.error = e;
                    }
                }
            }
        }
    }

    fn export(&mut self) -> Result<Option<String>, String> {
        let d = self.backup.as_ref().ok_or("")?;
        if d.pw.chars().count() < 8 {
            return Err(tr("Use uma senha com pelo menos 8 caracteres.").into());
        }
        if d.pw != d.pw2 {
            return Err(tr("As senhas não conferem.").into());
        }
        let passwords = self
            .store
            .nodes
            .iter()
            .filter(|n| !n.is_folder)
            .filter_map(|n| keyring(n.id)?.get_password().ok().map(|p| (n.id, p)))
            .collect();
        let bundle = model::Bundle {
            nodes: self.store.nodes.clone(),
            passwords,
        };
        let plain = serde_json::to_vec(&bundle).map_err(|e| e.to_string())?;
        let file = backup::encrypt(&plain, &d.pw)?;
        let Some(path) = rfd::FileDialog::new()
            .set_title(tr("Exportar conexões"))
            .set_file_name(tr("conexoes.rrmg"))
            .add_filter(tr("Backup do rustyRemote"), &["rrmg"])
            .save_file()
        else {
            return Ok(None);
        };
        std::fs::write(&path, file).map_err(|e| trf("Não foi possível salvar: {}", e))?;
        let n = self.store.nodes.iter().filter(|n| !n.is_folder).count();
        Ok(Some(
            tr("{n} conexões exportadas para {path}.")
                .replace("{n}", &n.to_string())
                .replace("{path}", &path.display().to_string()),
        ))
    }

    fn import(&mut self) -> Result<Option<String>, String> {
        let d = self.backup.as_ref().ok_or("")?;
        let plain = backup::decrypt(d.file.as_deref().unwrap_or_default(), &d.pw)?;
        let bundle: model::Bundle = serde_json::from_slice(&plain)
            .map_err(|_| tr("Conteúdo do backup inválido.").to_string())?;
        let count = bundle.nodes.iter().filter(|n| !n.is_folder).count();
        let map = self.store.import(bundle.nodes);
        for (old, new) in map {
            if let Some((_, pw)) = bundle.passwords.iter().find(|(id, _)| *id == old) {
                if let Some(e) = keyring(new) {
                    let _ = e.set_password(pw);
                }
            }
        }
        self.save();
        Ok(Some(trf("{} conexões importadas.", count)))
    }
}

/// Icon and label of the button that switches to the other theme.
fn theme_toggle(light: bool) -> (Icon, &'static str) {
    if light {
        (Icon::Moon, tr("Tema escuro"))
    } else {
        (Icon::Sun, tr("Tema claro"))
    }
}

/// Paints the native title bar in the theme's colours (Windows 11; ignored on older systems),
/// so it neither washes out nor clashes, while keeping snap, resize and the system buttons.
fn style_titlebar(hwnd: isize) {
    use windows::Win32::Foundation::{COLORREF, HWND};
    use windows::Win32::Graphics::Dwm::{
        DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute,
    };
    let p = theme::c();
    let bgr =
        |c: egui::Color32| COLORREF(c.r() as u32 | (c.g() as u32) << 8 | (c.b() as u32) << 16);
    let h = HWND(hwnd as _);
    let dark: i32 = p.dark as i32;
    unsafe {
        for (attr, val) in [
            (DWMWA_CAPTION_COLOR, bgr(p.base)),
            (DWMWA_TEXT_COLOR, bgr(p.text)),
        ] {
            let _ = DwmSetWindowAttribute(h, attr, &val as *const _ as _, 4);
        }
        let _ = DwmSetWindowAttribute(h, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const _ as _, 4);
    }
}

/// Cursor position in the main window's client area, in physical pixels.
fn cursor_pos(hwnd: isize) -> Option<egui::Pos2> {
    use windows::Win32::Foundation::{HWND, POINT};
    use windows::Win32::Graphics::Gdi::ScreenToClient;
    use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;
    let mut p = POINT::default();
    unsafe {
        GetCursorPos(&mut p).ok()?;
        ScreenToClient(HWND(hwnd as _), &mut p).ok().ok()?;
    }
    Some(egui::pos2(p.x as f32, p.y as f32))
}

/// Window/taskbar icon; the same art is embedded in the exe by build.rs (assets/icon.ico).
fn app_icon() -> egui::IconData {
    eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png")).unwrap_or_default()
}

fn take_focus(hwnd: isize) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus};
    let h = HWND(hwnd as _);
    unsafe {
        if GetFocus() != h {
            let _ = SetFocus(Some(h));
        }
    }
}

/// Keep egui's GPU surface from painting over the RDP child windows.
fn clip_children(hwnd: isize) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{
        GWL_STYLE, GetWindowLongPtrW, SetWindowLongPtrW, WS_CLIPCHILDREN,
    };
    unsafe {
        let h = HWND(hwnd as _);
        let style = GetWindowLongPtrW(h, GWL_STYLE);
        SetWindowLongPtrW(h, GWL_STYLE, style | WS_CLIPCHILDREN.0 as isize);
    }
}

fn dock_style(ui: &egui::Ui) -> Style {
    use theme::*;
    let mut s = Style::from_egui(ui.style());
    s.dock_area_padding = None;
    s.main_surface_border_stroke = Stroke::NONE;
    s.main_surface_border_rounding = CornerRadius::same(RADIUS_LG);
    // The strip is window chrome (base colour); the active tab takes the content colour so it
    // flows into the panel below with no line between them, like browser tabs.
    s.tab_bar.bg_fill = c().base;
    s.tab_bar.height = 38.0;
    s.tab_bar.hline_color = c().base;
    s.tab_bar.corner_radius = CornerRadius::ZERO;
    let top = CornerRadius {
        nw: RADIUS_LG,
        ne: RADIUS_LG,
        sw: 0,
        se: 0,
    };
    for (t, bg, fg, ring) in [
        (&mut s.tab.active, c().panel, c().text, false),
        (&mut s.tab.focused, c().panel, c().text, false),
        (&mut s.tab.hovered, c().row_hover, c().text, false),
        (&mut s.tab.inactive, c().base, c().text_muted, false),
        (&mut s.tab.active_with_kb_focus, c().panel, c().text, true),
        (&mut s.tab.focused_with_kb_focus, c().panel, c().text, true),
        (&mut s.tab.inactive_with_kb_focus, c().base, c().text, true),
    ] {
        t.bg_fill = bg;
        t.text_color = fg;
        t.outline_color = if ring {
            c().accent
        } else {
            Color32::TRANSPARENT
        };
        t.corner_radius = top;
    }
    s.tab.hline_below_active_tab_name = false;
    s.tab.minimum_width = Some(140.0);
    s.tab.spacing = 4.0;
    s.tab.tab_body.bg_fill = c().panel;
    s.tab.tab_body.stroke = Stroke::NONE;
    s.tab.tab_body.inner_margin = Margin::ZERO;
    // Square top-left only, where the first (active) tab joins the body.
    s.tab.tab_body.corner_radius = CornerRadius {
        nw: 0,
        ne: RADIUS_LG,
        sw: RADIUS_LG,
        se: RADIUS_LG,
    };
    s.buttons.close_tab_color = c().text_muted;
    s.buttons.close_tab_active_color = c().text;
    s.buttons.close_tab_bg_fill = c().card_hover;
    s.separator.color_idle = c().border;
    s.separator.color_hovered = c().border_strong;
    s.separator.color_dragged = c().accent;
    s.overlay.selection_color = c().accent.gamma_multiply(0.2);
    s
}

struct Viewer<'a> {
    quick: &'a mut String,
    quick_proto: &'a mut Protocol,
    /// Titles of the Home sections the user folded.
    home_collapsed: &'a mut HashSet<String>,
    /// Node id for the next quick-connect tab.
    quick_id: u64,
    probe: &'a probe::Prober,
    store: &'a Store,
    hwnd: isize,
    /// RDP tabs drawn this frame; the rest get hidden.
    shown: HashSet<u64>,
    /// Native child windows cover egui popups, so hide RDP while one is open.
    hide_rdp: bool,
    /// Screen areas egui draws over (flyout, update notice): cut out of RDP sessions.
    holes: Vec<egui::Rect>,
    actions: Vec<Action>,
}

impl Viewer<'_> {
    fn home(&mut self, ui: &mut egui::Ui) {
        if !self.store.nodes.iter().any(|n| !n.is_folder) {
            let body = tr("Crie a primeira para acessar um servidor por RDP ou SSH.");
            if theme::state_message(
                ui,
                Icon::Server,
                tr("Nenhuma conexão ainda"),
                body,
                Some(tr("Nova conexão")),
            ) {
                self.actions.push(Action::New { folder: false });
            }
            return;
        }
        let mut groups: Vec<(String, Option<u64>)> = vec![(tr("Acesso rápido").into(), None)];
        for f in self.store.nodes.iter().filter(|n| n.is_folder) {
            groups.push((self.store.folder_path(f.id), Some(f.id)));
        }
        let favs: Vec<Node> = self
            .store
            .nodes
            .iter()
            .filter(|n| n.favorite && !n.is_folder)
            .cloned()
            .collect();
        let mut recent: Vec<Node> = self
            .store
            .nodes
            .iter()
            .filter(|n| n.last_used > 0 && !n.is_folder)
            .cloned()
            .collect();
        recent.sort_by_key(|n| std::cmp::Reverse(n.last_used));
        recent.truncate(6);
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .show(ui, |ui| {
                Frame::new().inner_margin(Margin::same(24)).show(ui, |ui| {
                    self.quick_bar(ui);
                    ui.add_space(24.0);
                    for (title, items, recents) in [
                        (tr("Favoritos"), &favs, false),
                        (tr("Recentes"), &recent, true),
                    ] {
                        if items.is_empty() {
                            continue;
                        }
                        if self.section(ui, title) {
                            self.grid(ui, items, recents, true);
                            ui.add_space(14.0);
                        }
                    }
                    for (title, parent) in groups {
                        let items: Vec<Node> = self
                            .store
                            .children(parent)
                            .filter(|n| !n.is_folder)
                            .cloned()
                            .collect();
                        if items.is_empty() {
                            continue;
                        }
                        if self.section(ui, &title) {
                            self.grid(ui, &items, false, false);
                            ui.add_space(14.0);
                        }
                    }
                });
            });
    }

    /// Clickable Home section title with a chevron; returns whether the section is open.
    fn section(&mut self, ui: &mut egui::Ui, title: &str) -> bool {
        let open = !self.home_collapsed.contains(title);
        let chevron = if open {
            Icon::ChevronDown
        } else {
            Icon::ChevronRight
        };
        // Painted, not labels: labels take the pointer, so only the gap between them was clickable.
        let text = ui.painter().layout_no_wrap(
            title.to_string(),
            theme::semibold(theme::SIZE_TITLE),
            theme::c().text,
        );
        let size = vec2(22.0 + text.size().x + 4.0, 26.0);
        let (rect, r) = ui.allocate_exact_size(size, egui::Sense::click());
        let r = r.on_hover_cursor(egui::CursorIcon::PointingHand);
        let p = ui.painter();
        let muted = if r.hovered() {
            theme::c().text
        } else {
            theme::c().text_muted
        };
        p.text(
            egui::pos2(rect.left() + 8.0, rect.center().y),
            egui::Align2::CENTER_CENTER,
            chevron.unicode(),
            theme::icons(16.0),
            muted,
        );
        p.galley(
            egui::pos2(rect.left() + 22.0, rect.center().y - text.size().y / 2.0),
            text,
            theme::c().text,
        );
        if r.clicked() && !self.home_collapsed.remove(title) {
            self.home_collapsed.insert(title.to_string());
        }
        ui.add_space(10.0);
        open
    }

    /// "Conexão rápida": `[user@]host[:port]` (a web address for HTTP), protocol, Conectar. Nothing is saved.
    fn quick_bar(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new(tr("Conexão rápida")).font(theme::semibold(theme::SIZE_TITLE)));
        ui.add_space(10.0);
        let mut go = false;
        ui.horizontal(|ui| {
            let (seg_w, btn_w) = (250.0, 120.0);
            let gap = ui.spacing().item_spacing.x;
            let w = (ui.available_width() - seg_w - btn_w - 2.0 * gap).max(160.0);
            let hint = if self.quick_proto.is_web() { "https://10.0.0.5:8443" } else { tr("usuário@host:porta") };
            let r = ui.add_sized([w, theme::CONTROL_H], theme::text_input(self.quick).hint_text(hint));
            go |= r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            ui.allocate_ui(vec2(seg_w, theme::CONTROL_H), |ui| {
                const ALL: [Protocol; 4] = [Protocol::Rdp, Protocol::Ssh, Protocol::Vnc, Protocol::Http];
                let cur = ALL.iter().position(|p| p == self.quick_proto).unwrap_or(0);
                if let Some(i) = theme::segmented(ui, &["RDP", "SSH", "VNC", "HTTP"], cur) {
                    *self.quick_proto = ALL[i];
                }
            });
            go |= theme::primary_button_w(ui, Some(Icon::Play), tr("Conectar"), btn_w).clicked();
        });
        if go {
            if let Some(n) = Node::quick(self.quick, *self.quick_proto, self.quick_id) {
                self.actions.push(Action::Quick(n));
                self.quick.clear();
            }
        }
    }

    /// `show_folder`: name the parent folder on each card (sections that mix folders).
    fn grid(&mut self, ui: &mut egui::Ui, items: &[Node], recents: bool, show_folder: bool) {
        let now = now();
        let gap = 12.0;
        let avail = ui.available_width();
        let cols = ((avail + gap) / (190.0 + gap)).floor().max(1.0) as usize;
        let w = (avail - gap * (cols - 1) as f32) / cols as f32;
        for chunk in items.chunks(cols) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for n in chunk {
                    let sub = match (n.host.is_empty(), recents) {
                        (true, _) => tr("Sem host definido").to_string(),
                        (false, true) => format!("{} · {}", ago(n.last_used, now), n.host),
                        (false, false) => n.host.clone(),
                    };
                    let folder = n
                        .parent
                        .filter(|_| show_folder)
                        .and_then(|p| self.store.get(p))
                        .map(|f| f.name.as_str());
                    let r = theme::card(ui, vec2(w, 96.0), node_icon(n), &n.name, folder, &sub);
                    if let Some(up) = self.probe.get(n.id) {
                        let (color, tip) = if up {
                            (
                                theme::c().success,
                                trf("Online: porta {} respondeu", n.target().1),
                            )
                        } else {
                            (theme::c().danger, trf("Sem resposta na porta {}", n.target().1))
                        };
                        let center = egui::pos2(r.rect.right() - 18.0, r.rect.top() + 18.0);
                        ui.painter().circle_filled(center, 4.5, color);
                        let dot = egui::Rect::from_center_size(center, vec2(16.0, 16.0));
                        ui.interact(dot, r.id.with("status"), egui::Sense::hover())
                            .on_hover_text(tip);
                    }
                    let r = if n.description.trim().is_empty() {
                        r
                    } else {
                        r.on_hover_text(n.description.trim())
                    };
                    if r.clicked() {
                        self.actions.push(Action::Open(n.id));
                    }
                    r.context_menu(|ui| {
                        if ui.button(with_icon(Icon::Play, tr("Conectar"))).clicked() {
                            self.actions.push(Action::Open(n.id));
                        }
                        if n.protocol == Protocol::Ssh
                            && ui
                                .button(with_icon(Icon::FolderSync, tr("Arquivos (SFTP)")))
                                .clicked()
                        {
                            self.actions.push(Action::Files(n.id));
                        }
                        if ui.button(with_icon(Icon::Pencil, tr("Editar"))).clicked() {
                            self.actions.push(Action::Edit(n.id));
                        }
                        if ui.button(with_icon(Icon::Copy, tr("Duplicar"))).clicked() {
                            self.actions.push(Action::Duplicate(n.id));
                        }
                        if ui.button(with_icon(Icon::Trash2, tr("Excluir"))).clicked() {
                            self.actions.push(Action::Delete(n.id));
                        }
                    });
                }
            });
            ui.add_space(gap - ui.spacing().item_spacing.y);
        }
    }
}

impl TabViewer for Viewer<'_> {
    type Tab = Tab;

    fn title(&mut self, tab: &mut Tab) -> egui::WidgetText {
        if tab.uid == HOME {
            return with_icon(Icon::House, tr("Início")).into();
        }
        // The folder name goes on a smaller second line, so same-named servers can be told apart.
        let Some(folder) = self
            .store
            .get(tab.node)
            .and_then(|n| n.parent)
            .and_then(|p| self.store.get(p))
        else {
            return tab.title.clone().into();
        };
        let mut job = egui::text::LayoutJob::default();
        job.append(
            &tab.title,
            0.0,
            egui::TextFormat::simple(theme::body(theme::SIZE_BODY), Color32::PLACEHOLDER),
        );
        job.append(
            &format!("\n{}", folder.name),
            0.0,
            egui::TextFormat::simple(theme::body(11.0), theme::c().text_muted),
        );
        job.into()
    }

    fn on_tab_button(&mut self, tab: &mut Tab, response: &egui::Response) {
        if let Some(p) = self.store.get(tab.node).and_then(|n| n.parent) {
            response.clone().on_hover_text(self.store.folder_path(p));
        }
    }

    fn id(&mut self, tab: &mut Tab) -> egui::Id {
        egui::Id::unique(("tab", tab.uid))
    }

    fn is_closeable(&self, tab: &Tab) -> bool {
        tab.uid != HOME
    }

    fn allowed_in_windows(&self, _tab: &mut Tab) -> bool {
        false
    }

    fn scroll_bars(&self, _tab: &Tab) -> [bool; 2] {
        [false, false]
    }

    fn ui(&mut self, ui: &mut egui::Ui, tab: &mut Tab) {
        let r = ui.available_rect_before_wrap();
        let ppp = ui.ctx().pixels_per_point();
        let px = [
            r.min.x * ppp,
            r.min.y * ppp,
            r.width() * ppp,
            r.height() * ppp,
        ]
        .map(|v| v.round() as i32);
        if let Session::RdpPending(n) = &tab.session {
            let pw = keyring(n.cred_id()).and_then(|e| e.get_password().ok());
            tab.session = match rdp::RdpSession::connect(
                self.hwnd,
                px,
                &n.host,
                n.port,
                &n.username,
                &n.domain,
                pw.as_deref(),
                &n.rdp,
            ) {
                Ok(s) => Session::Rdp(s),
                Err(e) => Session::Failed {
                    node: n.clone(),
                    msg: e.message().to_string(),
                },
            };
        }
        // Web page sits under its toolbar (and the certificate warning, when there is one).
        let bar_h = match &tab.session {
            Session::Web(w) if w.cert_error() => 76.0,
            _ => 36.0,
        };
        let page = egui::Rect::from_min_max(egui::pos2(r.min.x, r.min.y + bar_h), r.max);
        let page_px = [
            page.min.x * ppp,
            page.min.y * ppp,
            page.width() * ppp,
            page.height() * ppp,
        ]
        .map(|v| v.round() as i32);
        if let Session::WebPending(n) = &tab.session {
            tab.session = match web::WebTab::connect(self.hwnd, page_px, &n.url(), n.trust_cert) {
                Ok(w) => Session::Web(w),
                Err(e) => Session::Failed {
                    node: n.clone(),
                    msg: trf("Não foi possível abrir a página: {}", e),
                },
            };
        }
        let mut retry = None;
        if let Session::Vnc(v, node) = &tab.session
            && let Some(msg) = v.error()
        {
            tab.session = Session::Failed { node: node.clone(), msg };
        }
        match &mut tab.session {
            Session::Home => self.home(ui),
            Session::Ssh(term) => {
                if term.show(ui).extra_menu_clicked == Some(0) {
                    self.actions.push(Action::Files(tab.node));
                }
            }
            Session::Rdp(s) => match s.status() {
                1 if !self.hide_rdp => {
                    self.shown.insert(tab.uid);
                    s.place(Some(px));
                    let holes = self
                        .holes
                        .iter()
                        .map(|h| h.intersect(r))
                        .filter(|h| h.is_positive())
                        .map(|h| {
                            [h.min.x - r.min.x, h.min.y - r.min.y, h.width(), h.height()]
                                .map(|v| (v * ppp).round() as i32)
                        })
                        .collect();
                    s.set_holes(holes);
                    if s.tick() {
                        ui.ctx()
                            .request_repaint_after(std::time::Duration::from_millis(100));
                    }
                    ui.allocate_rect(r, egui::Sense::hover());
                }
                1 => {
                    ui.allocate_rect(r, egui::Sense::hover());
                }
                st if st == 2 || s.is_resizing() => {
                    // Drives the reconnect after a resize (needs ticks while disconnected).
                    s.tick();
                    ui.vertical_centered(|ui| {
                        ui.add_space(ui.available_height() / 2.0 - 30.0);
                        ui.add(egui::Spinner::new().size(24.0).color(theme::c().accent));
                        ui.add_space(8.0);
                        ui.label(RichText::new(tr("Conectando…")).color(theme::c().text_muted));
                    });
                    ui.ctx()
                        .request_repaint_after(std::time::Duration::from_millis(250));
                }
                _ => {
                    if theme::state_message(
                        ui,
                        Icon::Unplug,
                        tr("Sessão encerrada"),
                        tr("A conexão remota foi fechada."),
                        Some(tr("Reconectar")),
                    ) {
                        let _ = s.reconnect();
                    }
                }
            },
            Session::Failed { node, msg } => {
                if theme::state_message(
                    ui,
                    Icon::TriangleAlert,
                    tr("Não foi possível conectar"),
                    msg,
                    Some(tr("Tentar novamente")),
                ) {
                    retry = Some(node.clone());
                }
            }
            Session::Web(w) => {
                if w.tick() {
                    ui.ctx()
                        .request_repaint_after(std::time::Duration::from_millis(200));
                }
                let url = w.url();
                let bar = egui::Rect::from_min_max(r.min, egui::pos2(r.max.x, page.min.y));
                ui.scope_builder(egui::UiBuilder::new().max_rect(bar.shrink2(vec2(6.0, 2.0))), |ui| {
                    ui.horizontal(|ui| {
                        if theme::icon_button(ui, Icon::ArrowLeft, tr("Voltar")).clicked() {
                            w.back();
                        }
                        if theme::icon_button(ui, Icon::RefreshCw, tr("Recarregar")).clicked() {
                            w.reload();
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if theme::icon_button(ui, Icon::ExternalLink, tr("Abrir no navegador")).clicked() {
                                let _ = std::process::Command::new("explorer.exe").arg(&url).spawn();
                            }
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&url)
                                        .font(theme::body(theme::SIZE_SMALL))
                                        .color(theme::c().text_muted),
                                )
                                .truncate(),
                            );
                        });
                    });
                    if w.cert_error() {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(Icon::TriangleAlert.unicode().to_string())
                                    .font(theme::icons(16.0))
                                    .color(theme::c().danger),
                            );
                            ui.label(tr("O certificado deste site não é confiável (autoassinado ou emitido para outro nome)."));
                            if theme::secondary_button(ui, None, tr("Continuar mesmo assim")).clicked() {
                                w.trust();
                                self.actions.push(Action::TrustCert(tab.node));
                            }
                        });
                    }
                });
                if self.hide_rdp {
                    w.place(None);
                } else {
                    self.shown.insert(tab.uid);
                    w.place(Some(page_px));
                    let holes = self
                        .holes
                        .iter()
                        .map(|h| h.intersect(page))
                        .filter(|h| h.is_positive())
                        .map(|h| {
                            [h.min.x - page.min.x, h.min.y - page.min.y, h.width(), h.height()]
                                .map(|v| (v * ppp).round() as i32)
                        })
                        .collect();
                    w.set_holes(holes);
                }
                ui.allocate_rect(r, egui::Sense::hover());
            }
            Session::Vnc(v, _) => v.show(ui, r),
            Session::RdpPending(_) | Session::WebPending(_) => {}
        }
        if let Some(node) = retry {
            tab.session = start(ui.ctx(), node);
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let mut actions = Vec::new();
        // A click on the egui side takes keyboard focus back from an RDP session's child window,
        // otherwise typing in the form would keep going to the remote desktop.
        if ctx.input(|i| i.pointer.any_pressed()) {
            take_focus(self.hwnd);
        }
        self.tab_keys(&ctx);
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::K)) {
            self.palette = Some(Default::default());
        }

        if !ctx.egui_wants_keyboard_input() {
            if let Some(id) = self.selected {
                if ctx.input(|i| i.key_pressed(egui::Key::Delete)) {
                    actions.push(Action::Delete(id));
                }
                if ctx.input(|i| i.key_pressed(egui::Key::Enter)) {
                    actions.push(Action::Open(id));
                }
            }
        }
        if self.confirm_delete.is_none()
            && self.renaming.is_none()
            && ctx.input(|i| i.key_pressed(egui::Key::Escape))
        {
            // Esc steps back: form to list, then closes the flyout.
            if self.inspector {
                self.inspector = false;
            } else {
                self.flyout = false;
            }
        }
        if !ctx.egui_wants_keyboard_input() && ctx.input(|i| i.key_pressed(egui::Key::F2)) {
            if let Some(id) = self.selected {
                actions.push(Action::Rename(id));
            }
        }

        let sidebar_frame = Frame::new().fill(theme::c().base).inner_margin(Margin {
            left: 8,
            right: 8,
            top: 10,
            bottom: 10,
        });
        // What egui draws over the tabs; RDP stays visible around it.
        let mut holes = Vec::new();
        if !self.store.sidebar_unpinned {
            self.flyout = false;
            egui::Panel::left("sidebar")
                .resizable(true)
                .default_size(280.0)
                .min_size(260.0)
                .show_separator_line(false)
                .frame(sidebar_frame)
                .show(ui, |ui| self.sidebar(ui, &mut actions));
        } else {
            // Collapsed: a slim rail; hovering its tab slides the sidebar out over the content.
            let rail = egui::Panel::left("rail")
                .exact_size(44.0)
                .resizable(false)
                .show_separator_line(false)
                .frame(
                    Frame::new()
                        .fill(theme::c().base)
                        .inner_margin(Margin::symmetric(4, 10)),
                )
                .show(ui, |ui| {
                    let r = theme::rail_button(ui, Icon::Network, tr("Conexões"), self.flyout);
                    if r.hovered() || r.clicked() {
                        self.flyout = true;
                    }
                    ui.with_layout(egui::Layout::bottom_up(egui::Align::Center), |ui| {
                        let (icon, label) = theme_toggle(self.store.light_theme);
                        if theme::icon_button(ui, icon, label).clicked() {
                            actions.push(Action::ToggleTheme);
                        }
                    });
                });
            let rail_rect = rail.response.rect;
            if self.flyout {
                let area = egui::Area::new(egui::Id::unique("sidebar-flyout"))
                    .order(egui::Order::Foreground)
                    .fixed_pos(egui::pos2(rail_rect.right(), rail_rect.top()))
                    .show(&ctx, |ui| {
                        sidebar_frame
                            .stroke(Stroke::new(1.0, theme::c().border))
                            .show(ui, |ui| {
                                ui.set_width(284.0);
                                ui.set_height(rail_rect.height() - 20.0);
                                self.sidebar(ui, &mut actions);
                            });
                    });
                holes.push(area.response.rect);
                // Close on a click outside the rail and the flyout (popups opened from it stay safe).
                let pressed_outside = ctx.input(|i| {
                    i.pointer.any_pressed()
                        && i.pointer.interact_pos().is_some_and(|p| {
                            !area.response.rect.contains(p) && !rail_rect.contains(p)
                        })
                });
                // An RDP session is a native window: egui sees no pointer over it, so ask Windows
                // where the cursor is and close once it moves past the flyout onto the session.
                let over_session = cursor_pos(self.hwnd).is_some_and(|p| {
                    let p = p / ctx.pixels_per_point();
                    p.x > area.response.rect.right() + 8.0 && ctx.content_rect().contains(p)
                });
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
                if (pressed_outside || over_session)
                    && !egui::Popup::is_any_open(&ctx)
                    && self.confirm_delete.is_none()
                    && self.renaming.is_none()
                    && !self.inspector
                {
                    self.flyout = false;
                }
            }
        }

        let hide_rdp = self.confirm_delete.is_some()
            || self.backup.is_some()
            || self.about
            || self.trash_open
            || self.palette.is_some()
            || egui::Popup::is_any_open(&ctx);
        self.probe.set_targets(
            self.store
                .nodes
                .iter()
                .filter(|n| !n.is_folder && !n.host.trim().is_empty())
                .map(|n| {
                    let (host, port) = n.target();
                    (n.id, host, port)
                })
                .collect(),
        );
        // Checks again every hour, so a long-running app also gets the notice.
        if !self.store.auto_update_off && self.last_check.elapsed() > UPDATE_EVERY {
            self.last_check = std::time::Instant::now();
            self.updater.check(&ctx);
        }
        ctx.request_repaint_after(UPDATE_EVERY);
        holes.extend(update_toast(&ctx, &self.updater, &mut self.status));
        // SFTP windows: float over the tabs; closing one ends its connection.
        let screen = ctx.content_rect();
        self.files.retain_mut(|w| {
            let mut open = true;
            let shown = egui::Window::new(&w.title)
                .id(files_id(w.uid))
                .open(&mut open)
                .default_size([screen.width() * 0.7, screen.height() * 0.7])
                .pivot(egui::Align2::CENTER_CENTER)
                .default_pos(screen.center())
                .min_size([640.0, 360.0])
                .resizable(true)
                .collapsible(true)
                .show(&ctx, |ui| w.panel.show(ui));
            if let Some(r) = shown {
                holes.push(r.response.rect);
            }
            open
        });
        // Tooltips and menus can reach over a session, whose native window would cover them.
        let popups: Vec<egui::Rect> = ctx.memory(|m| {
            m.areas()
                .visible_layer_ids()
                .into_iter()
                .filter(|l| matches!(l.order, egui::Order::Tooltip | egui::Order::Foreground))
                .filter_map(|l| m.area_rect(l.id))
                .collect()
        });
        if !popups.is_empty() {
            // Rects lag a frame; repaint so the hole follows the popup and closes after it.
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        holes.extend(popups);
        let mut viewer = Viewer {
            quick: &mut self.quick,
            quick_proto: &mut self.quick_proto,
            home_collapsed: &mut self.home_collapsed,
            quick_id: QUICK_BASE - self.next_tab,
            probe: &self.probe,
            store: &self.store,
            hwnd: self.hwnd,
            shown: HashSet::new(),
            hide_rdp,
            holes,
            actions: Vec::new(),
        };
        // Chrome-coloured frame: the tab strip sits on it and the rounded tab body is the content card.
        let main = Frame::new()
            .fill(theme::c().base)
            // Inner (painted) margin, not outer: an outer margin is left unpainted and shows black.
            .inner_margin(Margin {
                left: 0,
                right: 8,
                top: 6,
                bottom: 8,
            });
        egui::CentralPanel::default().frame(main).show(ui, |ui| {
            if !self.status.is_empty() {
                Frame::new()
                    .inner_margin(Margin::symmetric(14, 8))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(Icon::TriangleAlert.unicode().to_string())
                                    .font(theme::icons(16.0))
                                    .color(theme::c().danger),
                            );
                            ui.label(RichText::new(&self.status).color(theme::c().text));
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if theme::icon_button(ui, Icon::X, tr("Dispensar")).clicked() {
                                        self.status.clear();
                                    }
                                },
                            );
                        });
                    });
            }
            if !self.notice.is_empty() {
                Frame::new()
                    .inner_margin(Margin::symmetric(14, 8))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(Icon::CircleCheck.unicode().to_string())
                                    .font(theme::icons(16.0))
                                    .color(theme::c().accent),
                            );
                            ui.label(RichText::new(&self.notice).color(theme::c().text));
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if theme::icon_button(ui, Icon::X, tr("Dispensar")).clicked() {
                                        self.notice.clear();
                                    }
                                },
                            );
                        });
                    });
            }
            DockArea::new(&mut self.dock)
                .style(dock_style(ui))
                .show_leaf_close_all_buttons(false)
                .show_leaf_collapse_buttons(false)
                .show_inside(ui, &mut viewer);
        });
        let shown = std::mem::take(&mut viewer.shown);
        actions.append(&mut viewer.actions);
        for (_, tab) in self.dock.iter_all_tabs_mut() {
            if shown.contains(&tab.uid) {
                continue;
            }
            match &tab.session {
                Session::Rdp(s) => s.place(None),
                Session::Web(w) => w.place(None),
                _ => {}
            }
        }

        self.backup_dialog(&ctx);
        self.about_dialog(&ctx);
        self.trash_dialog(&ctx);
        self.palette_ui(&ctx, &mut actions);

        if let Some(id) = self.confirm_delete {
            let (name, folder) = self
                .store
                .get(id)
                .map(|n| (n.name.clone(), n.is_folder))
                .unwrap_or_default();
            let body = if folder {
                tr("A pasta e tudo dentro dela vão para Excluídos recentemente.")
            } else {
                tr("A conexão vai para Excluídos recentemente.")
            };
            egui::Modal::new(egui::Id::unique("confirm-delete")).show(&ctx, |ui| {
                ui.set_width(360.0);
                ui.label(
                    RichText::new(trf("Excluir “{}”?", name))
                        .font(theme::semibold(theme::SIZE_TITLE)),
                );
                ui.label(RichText::new(body).color(theme::c().text_muted));
                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    if theme::primary_button(ui, Some(Icon::Trash2), tr("Excluir")).clicked() {
                        self.delete(id);
                        self.confirm_delete = None;
                    }
                    if theme::secondary_button(ui, None, tr("Cancelar")).clicked()
                        || ui.input(|i| i.key_pressed(egui::Key::Escape))
                    {
                        self.confirm_delete = None;
                    }
                });
            });
        }

        self.apply(&ctx, actions);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn date_format() {
        let d = super::date(1_798_000_000);
        assert_eq!(d.len(), 16, "{d}");
        assert!(d.starts_with("2026-12-"), "{d}");
    }

    #[test]
    fn ago_labels() {
        let t = 1_000_000;
        assert_eq!(super::ago(t, t + 5), "agora");
        assert_eq!(super::ago(t, t + 300), "há 5 min");
        assert_eq!(super::ago(t, t + 7200), "há 2 h");
        assert_eq!(super::ago(t, t + 90_000), "ontem");
        assert_eq!(super::ago(t, t + 4 * 86_400), "há 4 dias");
        assert_eq!(super::ago(t + 10, t), "agora");
    }
}
