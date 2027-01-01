//! SFTP tab: this PC on the left, the server on the right, transfers along the bottom.
//! The SSH/SFTP work runs on its own thread (tokio); the UI only reads shared state.
use crate::i18n::{tr, trf};
use crate::theme::{self, Icon};
use eframe::egui::{
    self, Align2, Color32, CornerRadius, Rect, Sense, Stroke, StrokeKind, UiBuilder, pos2, vec2,
};
use russh::client::KeyboardInteractiveAuthResponse as KbdReply;
use russh::keys::{self, PrivateKeyWithHashAlg, PublicKeyOrCertificate};
use russh_sftp::client::SftpSession;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Instant, UNIX_EPOCH};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{Semaphore, mpsc};

const ROW_H: f32 = 30.0;
const CANCELED: &str = "\u{0}canceled";

#[derive(Clone)]
struct Entry {
    name: String,
    dir: bool,
    size: u64,
    /// Unix seconds; 0 when unknown.
    mtime: u64,
    /// Unix permission bits; 0 when unknown (this PC).
    mode: u32,
}

#[derive(Clone, PartialEq)]
enum JobState {
    Waiting,
    Running,
    Done,
    Failed(String),
    Canceled,
}

struct Job {
    name: String,
    up: bool,
    total: AtomicU64,
    done: AtomicU64,
    cancel: AtomicBool,
    state: Mutex<JobState>,
    started: Mutex<Option<Instant>>,
}

impl Job {
    fn state(&self) -> JobState {
        self.state.lock().unwrap().clone()
    }
    fn set(&self, s: JobState) {
        *self.state.lock().unwrap() = s;
    }
}

#[derive(Clone, PartialEq, Default)]
enum Link {
    #[default]
    Connecting,
    Ready,
    Failed(String),
}

/// Written by the worker thread, read by the UI.
#[derive(Default)]
struct Remote {
    link: Link,
    cwd: String,
    entries: Vec<Entry>,
    error: Option<String>,
    jobs: Vec<Arc<Job>>,
    /// Bumped when a transfer ends, so the UI reloads this PC's folder.
    finished: u64,
    /// A file read for the editor: path and contents, or why it can't be edited.
    opened: Option<Result<(String, String), String>>,
    /// Result of the last editor save.
    saved: Option<Result<(), String>>,
}

/// Biggest file the editor opens.
/// Transfers card: header height and one row's height.
const JOBS_HEAD: f32 = 38.0;
const JOB_ROW: f32 = 54.0;
const EDIT_MAX: u64 = 2 * 1024 * 1024;

struct Editor {
    path: String,
    text: String,
    /// Text as last saved, to know about unsaved changes.
    orig: String,
    crlf: bool,
    saving: bool,
    note: Option<String>,
    /// Asking "discard changes?" before closing.
    closing: bool,
    /// Ctrl+F bar: what is searched (`None` = closed), which match is current, scroll to it.
    find: Option<String>,
    hit: usize,
    goto: bool,
}

enum Cmd {
    List(String),
    Mkdir(String),
    Rename(String, String),
    Delete(String, bool),
    /// Local file or folder, remote folder to put it in.
    Upload(PathBuf, String),
    /// Remote path, is a folder, local folder to put it in.
    Download(String, bool, PathBuf),
    /// Read a text file for the editor.
    Open(String),
    Save(String, Vec<u8>),
    Chmod(String, u32),
}

/// Rows dragged from one side to the other.
struct Drag {
    remote: bool,
    items: Vec<(String, bool)>,
}

enum Prompt {
    NewDir {
        remote: bool,
        name: String,
    },
    Rename {
        remote: bool,
        old: String,
        name: String,
    },
    Delete {
        remote: bool,
        items: Vec<(String, bool)>,
    },
    /// Server only. `mode` is the octal text being typed.
    Chmod {
        items: Vec<(String, bool)>,
        mode: String,
    },
}

pub struct Panel {
    host: String,
    port: u16,
    user: String,
    pass: Option<String>,
    st: Arc<Mutex<Remote>>,
    tx: mpsc::UnboundedSender<Cmd>,
    /// Empty = the list of drives.
    local_dir: PathBuf,
    local: Vec<Entry>,
    local_err: Option<String>,
    sel: [HashSet<String>; 2],
    /// Column (0 name, 1 size, 2 modified) and ascending.
    sort: (u8, bool),
    prompt: Option<Prompt>,
    seen_finished: u64,
    editor: Option<Editor>,
    /// Last server error, shown for a few seconds.
    toast: Option<(String, Instant)>,
    /// Password typed after a refused login.
    typed: String,
    /// Connection the password belongs to, for "save password".
    node: u64,
    remember: bool,
    /// Typed password to save once the login works.
    save: Option<String>,
    /// Path field text per side, while the user types in it.
    path_text: [String; 2],
    /// Hide dot files, per side.
    hide: [bool; 2],
}

impl Panel {
    pub fn new(
        ctx: &egui::Context,
        host: &str,
        port: u16,
        user: &str,
        pass: Option<String>,
        node: u64,
    ) -> Self {
        let st = Arc::new(Mutex::new(Remote::default()));
        let tx = spawn(ctx, host, port, user, pass.clone(), st.clone());
        let local_dir = std::env::var_os("USERPROFILE")
            .map(PathBuf::from)
            .unwrap_or_default();
        let mut p = Self {
            host: host.into(),
            port,
            user: user.into(),
            pass,
            st,
            tx,
            local_dir,
            local: Vec::new(),
            local_err: None,
            sel: Default::default(),
            sort: (0, true),
            prompt: None,
            seen_finished: 0,
            editor: None,
            toast: None,
            typed: String::new(),
            node,
            remember: true,
            save: None,
            path_text: Default::default(),
            hide: [false; 2],
        };
        p.reload_local();
        p
    }

    fn send(&self, c: Cmd) {
        let _ = self.tx.send(c);
    }

    fn reload_local(&mut self) {
        match read_local(&self.local_dir) {
            Ok(v) => {
                self.local = v;
                self.local_err = None;
            }
            Err(e) => {
                self.local = Vec::new();
                self.local_err = Some(e);
            }
        }
        self.sel[0].clear();
    }

    fn go_local(&mut self, dir: PathBuf) {
        self.local_dir = dir;
        self.reload_local();
    }

    fn local_path(&self, name: &str) -> PathBuf {
        if self.local_dir.as_os_str().is_empty() {
            PathBuf::from(format!("{name}\\"))
        } else {
            self.local_dir.join(name)
        }
    }

    /// Sends the given rows to the other side.
    fn transfer(&mut self, from_remote: bool, items: Vec<(String, bool)>, cwd: &str) {
        for (name, dir) in items {
            if from_remote {
                if self.local_dir.as_os_str().is_empty() {
                    continue;
                }
                self.send(Cmd::Download(
                    rjoin(cwd, &name),
                    dir,
                    self.local_dir.clone(),
                ));
            } else {
                self.send(Cmd::Upload(self.local_path(&name), cwd.to_string()));
            }
        }
    }

    pub fn show(&mut self, ui: &mut egui::Ui) {
        let (link, cwd, entries, jobs, error, finished) = {
            let mut s = self.st.lock().unwrap();
            (
                s.link.clone(),
                s.cwd.clone(),
                s.entries.clone(),
                s.jobs.clone(),
                s.error.take(),
                s.finished,
            )
        };
        if finished != self.seen_finished {
            self.seen_finished = finished;
            self.reload_local();
        }
        if let Some(e) = error {
            self.toast = Some((e, Instant::now()));
        }
        match link {
            Link::Connecting => {
                ui.vertical_centered(|ui| {
                    ui.add_space(ui.available_height() / 2.0 - 30.0);
                    ui.add(egui::Spinner::new().size(24.0).color(theme::c().accent));
                    ui.add_space(8.0);
                    ui.label(
                        egui::RichText::new(trf("Abrindo arquivos de {}…", &self.host))
                            .color(theme::c().text_muted),
                    );
                });
                return;
            }
            Link::Failed(msg) => {
                let mut retry = theme::state_message(
                    ui,
                    Icon::TriangleAlert,
                    tr("Não foi possível abrir o SFTP"),
                    &msg,
                    Some(tr("Tentar novamente")),
                );
                // Login refused: let the user type the password here (used only for this tab).
                if msg
                    == tr(
                        "O servidor recusou o login. Confira o usuário e a senha salva na conexão.",
                    )
                {
                    ui.vertical_centered(|ui| {
                        ui.add_space(12.0);
                        ui.set_max_width(280.0);
                        let r = ui.add(
                            theme::text_input(&mut self.typed)
                                .password(true)
                                .hint_text(tr("Senha"))
                                .desired_width(280.0),
                        );
                        if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                            retry = true;
                        }
                        ui.checkbox(&mut self.remember, tr("Salvar senha na conexão"));
                    });
                    if retry && !self.typed.is_empty() {
                        self.pass = Some(std::mem::take(&mut self.typed));
                        self.save = self.pass.clone().filter(|_| self.remember);
                    }
                }
                if retry {
                    self.st = Arc::new(Mutex::new(Remote::default()));
                    self.tx = spawn(
                        ui.ctx(),
                        &self.host,
                        self.port,
                        &self.user,
                        self.pass.clone(),
                        self.st.clone(),
                    );
                }
                return;
            }
            Link::Ready => {
                // The typed password worked: keep it with the connection (SSH tab uses it too).
                if let Some(p) = self.save.take() {
                    let saved = keyring::Entry::new(crate::KEYRING_SERVICE, &self.node.to_string())
                        .and_then(|e| e.set_password(&p));
                    if let Err(e) = saved {
                        self.toast = Some((trf("A senha não foi salva: {}", e), Instant::now()));
                    }
                }
            }
        }

        let mut ev = Vec::new();
        let full = ui.available_rect_before_wrap().shrink(2.0);
        ui.allocate_rect(full, Sense::hover());
        let jobs_h = if jobs.is_empty() {
            0.0
        } else {
            JOBS_HEAD + (JOB_ROW + 4.0) * jobs.len().min(3) as f32 + 8.0
        };
        let body = Rect::from_min_max(full.min, pos2(full.max.x, full.max.y - jobs_h));
        let half = body.width() / 2.0;
        let left = Rect::from_min_size(body.min, vec2(half, body.height()));
        let right = Rect::from_min_max(pos2(left.max.x, body.min.y), body.max);
        ui.painter().vline(
            left.max.x,
            body.y_range(),
            Stroke::new(1.0, theme::c().border),
        );

        let hide = self.hide;
        let keep = |v: &mut Vec<Entry>, side: usize| {
            if hide[side] {
                v.retain(|e| !e.name.starts_with('.'));
            }
        };
        let mut local = self.local.clone();
        let mut remote = entries;
        keep(&mut local, 0);
        keep(&mut remote, 1);
        sort(&mut local, self.sort);
        sort(&mut remote, self.sort);
        let local_path = self.local_dir.to_string_lossy().to_string();
        let who = if self.user.is_empty() {
            self.host.clone()
        } else {
            format!("{}@{}", self.user, self.host)
        };
        ui.scope_builder(UiBuilder::new().max_rect(left), |ui| {
            self.pane(
                ui,
                false,
                &local,
                &local_path,
                tr("Este computador"),
                &whoami(),
                &mut ev,
            );
        });
        ui.scope_builder(UiBuilder::new().max_rect(right), |ui| {
            self.pane(
                ui,
                true,
                &remote,
                &cwd,
                &self.host.clone(),
                &who,
                &mut ev,
            );
        });

        // Files dragged in from Windows Explorer go to the server folder.
        let (hovering, dropped) = ui.input(|i| {
            (
                !i.raw.hovered_files.is_empty(),
                i.raw
                    .dropped_files
                    .iter()
                    .map(|f| f.path().to_path_buf())
                    .filter(|p| !p.as_os_str().is_empty())
                    .collect::<Vec<_>>(),
            )
        });
        if hovering {
            drop_hint(ui, right, &trf("Solte para enviar para {}", &cwd));
        }
        for p in dropped {
            self.send(Cmd::Upload(p, cwd.clone()));
        }
        // Rows dragged across the two panes.
        if let Some(d) = egui::DragAndDrop::payload::<Drag>(ui.ctx()) {
            let target = if d.remote { left } else { right };
            let over = ui
                .input(|i| i.pointer.hover_pos())
                .is_some_and(|p| target.contains(p));
            if over {
                let msg = if d.remote {
                    tr("Solte para baixar aqui")
                } else {
                    tr("Solte para enviar para o servidor")
                };
                drop_hint(ui, target, msg);
                if ui.input(|i| i.pointer.any_released()) {
                    if let Some(d) = egui::DragAndDrop::take_payload::<Drag>(ui.ctx()) {
                        ev.push(Ev::Transfer(d.remote, d.items.clone()));
                    }
                }
            }
        }

        if !jobs.is_empty() {
            let r = Rect::from_min_max(pos2(full.min.x, body.max.y + 10.0), full.max);
            ui.scope_builder(UiBuilder::new().max_rect(r), |ui| self.jobs(ui, &jobs));
            if jobs
                .iter()
                .any(|j| matches!(j.state(), JobState::Running | JobState::Waiting))
            {
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(200));
            }
        }

        for e in ev {
            match e {
                Ev::Open(remote, name) => {
                    if remote {
                        self.sel[1].clear();
                        self.send(Cmd::List(rjoin(&cwd, &name)));
                    } else {
                        let p = self.local_path(&name);
                        self.go_local(p);
                    }
                }
                Ev::Goto(remote, path) => {
                    if remote {
                        self.sel[1].clear();
                        self.send(Cmd::List(path));
                    } else {
                        self.go_local(PathBuf::from(path));
                    }
                }
                Ev::Up(remote) => {
                    if remote {
                        self.sel[1].clear();
                        self.send(Cmd::List(rparent(&cwd)));
                    } else {
                        let up = self
                            .local_dir
                            .parent()
                            .map(Path::to_path_buf)
                            .unwrap_or_default();
                        self.go_local(up);
                    }
                }
                Ev::Refresh(remote) => {
                    if remote {
                        self.send(Cmd::List(cwd.clone()));
                    } else {
                        self.reload_local();
                    }
                }
                Ev::Transfer(from_remote, items) => self.transfer(from_remote, items, &cwd),
                Ev::Prompt(p) => self.prompt = Some(p),
                Ev::Edit(name) => self.send(Cmd::Open(rjoin(&cwd, &name))),
            }
        }
        // Server errors: a red pill over the panes for a few seconds.
        if let Some((msg, at)) = &self.toast {
            if at.elapsed().as_secs() < 6 {
                let c = theme::c();
                let p = ui.ctx().layer_painter(egui::LayerId::new(
                    egui::Order::Foreground,
                    egui::Id::new("sftp_toast"),
                ));
                let g = p.layout(
                    msg.clone(),
                    theme::body(theme::SIZE_BODY),
                    c.on_accent,
                    (full.width() * 0.6).max(200.0),
                );
                let r = Rect::from_center_size(
                    pos2(full.center().x, full.top() + 28.0),
                    g.size() + vec2(28.0, 16.0),
                );
                p.rect_filled(r, theme::RADIUS_LG, c.danger);
                p.galley(r.min + vec2(14.0, 8.0), g, c.on_accent);
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(500));
            } else {
                self.toast = None;
            }
        }
        self.prompt_ui(ui.ctx(), &cwd);
        self.editor_ui(ui.ctx());
    }

    fn editor_ui(&mut self, ctx: &egui::Context) {
        let (opened, saved) = {
            let mut s = self.st.lock().unwrap();
            (s.opened.take(), s.saved.take())
        };
        match opened {
            Some(Ok((path, raw))) => {
                let crlf = raw.contains("\r\n");
                let text = raw.replace("\r\n", "\n");
                self.editor = Some(Editor {
                    path,
                    orig: text.clone(),
                    text,
                    crlf,
                    saving: false,
                    note: None,
                    closing: false,
                    find: None,
                    hit: 0,
                    goto: false,
                });
            }
            Some(Err(e)) => self.toast = Some((e, Instant::now())),
            None => {}
        }
        let Some(ed) = &mut self.editor else {
            return;
        };
        if let Some(r) = saved {
            ed.saving = false;
            match r {
                Ok(()) => {
                    ed.orig = ed.text.clone();
                    ed.note = Some(tr("Salvo").into());
                }
                Err(e) => ed.note = Some(e),
            }
        }
        let c = theme::c();
        let screen = ctx.content_rect();
        let dirty = ed.text != ed.orig;
        let mut save = ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::S));
        let focus_find = ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::F));
        if focus_find {
            ed.find.get_or_insert_default();
        }
        let matches = ed.find.as_deref().map(|q| find_all(&ed.text, q)).unwrap_or_default();
        if ed.hit >= matches.len() {
            ed.hit = 0;
        }
        let mut close = false;
        egui::Modal::new(egui::Id::new("sftp_editor"))
            .frame(
                egui::Frame::new()
                    .fill(c.panel)
                    .stroke(Stroke::new(1.0, c.border))
                    .corner_radius(theme::RADIUS_LG)
                    .inner_margin(16),
            )
            .show(ctx, |ui| {
                let w = (screen.width() * 0.86).max(480.0);
                let h = (screen.height() * 0.80).max(320.0);
                ui.set_width(w);
                // Header: path, host, line ending, save, close.
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        let title = if dirty {
                            format!("{} ●", ed.path)
                        } else {
                            ed.path.clone()
                        };
                        ui.label(
                            egui::RichText::new(title)
                                .monospace()
                                .size(theme::SIZE_TITLE)
                                .color(c.text),
                        );
                        ui.label(
                            egui::RichText::new(&self.host)
                                .font(theme::body(theme::SIZE_SMALL))
                                .color(c.text_muted),
                        );
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if theme::icon_button(ui, Icon::X, tr("Fechar")).clicked() {
                            close = true;
                        }
                        let label = if ed.saving {
                            tr("Salvando…")
                        } else {
                            tr("Salvar")
                        };
                        if ui
                            .add_enabled(
                                dirty && !ed.saving,
                                egui::Button::new(theme::with_icon(Icon::Save, label)),
                            )
                            .clicked()
                        {
                            save = true;
                        }
                        if let Some(i) =
                            theme::segmented(ui, &["CRLF", "LF"], if ed.crlf { 0 } else { 1 })
                        {
                            let crlf = i == 0;
                            if crlf != ed.crlf {
                                ed.crlf = crlf;
                                // Changing the line ending is a change to save.
                                ed.orig.push('\u{0}');
                            }
                        }
                    });
                });
                if let Some(q) = &mut ed.find {
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        let r = ui.add(
                            theme::text_input(q)
                                .id(egui::Id::new("sftp_editor_find"))
                                .hint_text(tr("Localizar"))
                                .desired_width(260.0),
                        );
                        if focus_find {
                            r.request_focus();
                        }
                        if r.changed() {
                            ed.hit = 0;
                            ed.goto = true;
                        }
                        let n = matches.len();
                        let mut step = |back: bool| {
                            if n > 0 {
                                ed.hit = if back { (ed.hit + n - 1) % n } else { (ed.hit + 1) % n };
                                ed.goto = true;
                            }
                        };
                        if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                            step(ui.input(|i| i.modifiers.shift));
                            r.request_focus();
                        }
                        if theme::icon_button(ui, Icon::ChevronUp, tr("Anterior (Shift+Enter)")).clicked() {
                            step(true);
                        }
                        if theme::icon_button(ui, Icon::ChevronDown, tr("Próximo (Enter)")).clicked() {
                            step(false);
                        }
                        let count = match n {
                            0 if q.is_empty() => String::new(),
                            0 => tr("Nada encontrado").into(),
                            n => trf("{} de {}", ed.hit + 1).replacen("{}", &n.to_string(), 1),
                        };
                        ui.label(egui::RichText::new(count).font(theme::body(theme::SIZE_SMALL)).color(c.text_muted));
                    });
                }
                ui.add_space(10.0);
                // Body: line numbers + text, scrolling together.
                let font = egui::FontId::monospace(13.5);
                let mut cursor = None;
                egui::Frame::new()
                    .fill(c.input)
                    .stroke(Stroke::new(1.0, c.border))
                    .corner_radius(theme::RADIUS)
                    .show(ui, |ui| {
                        egui::ScrollArea::both()
                            .id_salt("editor_scroll")
                            .max_height(h)
                            .min_scrolled_height(h)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                ui.horizontal_top(|ui| {
                                    let lines = ed.text.matches('\n').count() + 1;
                                    let nums = (1..=lines)
                                        .map(|n| n.to_string())
                                        .collect::<Vec<_>>()
                                        .join("\n");
                                    ui.add_space(6.0);
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(nums)
                                                .font(font.clone())
                                                .color(c.text_muted),
                                        )
                                        .selectable(false),
                                    );
                                    let out = egui::TextEdit::multiline(&mut ed.text)
                                        .font(font.clone())
                                        .code_editor()
                                        .frame(egui::Frame::NONE)
                                        .lock_focus(true)
                                        .desired_width(f32::INFINITY)
                                        .desired_rows(lines.max(30))
                                        .show(ui);
                                    cursor = out.cursor_range.map(|r| r.primary.index);
                                    // Current match: highlighted, selected, and scrolled into view when it changes.
                                    if let (Some(q), Some(&at)) = (&ed.find, matches.get(ed.hit)) {
                                        let (a, b) = (
                                            egui::text::CCursor::new(at),
                                            egui::text::CCursor::new(at + q.chars().count()),
                                        );
                                        let rect = out
                                            .galley
                                            .pos_from_cursor(a)
                                            .union(out.galley.pos_from_cursor(b))
                                            .translate(out.galley_pos.to_vec2());
                                        ui.painter().rect_filled(rect.expand(1.0), 2.0, c.accent.gamma_multiply(0.35));
                                        if ed.goto {
                                            ed.goto = false;
                                            ui.scroll_to_rect(rect, Some(egui::Align::Center));
                                            let mut st = out.state;
                                            st.cursor.set_char_range(Some(egui::text::CCursorRange::two(a, b)));
                                            st.store(ui.ctx(), out.response.id);
                                        }
                                    }
                                });
                            });
                    });
                // Footer: line/column, size, encoding, last note.
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let muted = |t: String| {
                        egui::RichText::new(t)
                            .font(theme::body(theme::SIZE_SMALL))
                            .color(c.text_muted)
                    };
                    if let Some(idx) = cursor {
                        let before: String = ed.text.chars().take(idx.into()).collect();
                        let line = before.matches('\n').count() + 1;
                        let col = before.rsplit('\n').next().map_or(0, |l| l.chars().count()) + 1;
                        ui.label(muted(trf("Linha {}, coluna {}", line).replacen(
                            "{}",
                            &col.to_string(),
                            1,
                        )));
                    }
                    ui.label(muted(human(ed.text.len() as u64)));
                    ui.label(muted("UTF-8".into()));
                    if let Some(n) = &ed.note {
                        ui.label(muted(n.clone()));
                    }
                });
                if ed.closing {
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(tr("Há alterações não salvas.")).color(c.danger),
                        );
                        if theme::secondary_button(ui, None, tr("Descartar")).clicked() {
                            ed.orig = ed.text.clone();
                            close = true;
                        }
                        if theme::secondary_button(ui, None, tr("Continuar editando")).clicked() {
                            ed.closing = false;
                        }
                    });
                }
                if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    // Esc closes the search bar first, then the editor.
                    if ed.find.take().is_none() {
                        close = true;
                    }
                }
            });
        if save && ed.text != ed.orig && !ed.saving {
            ed.saving = true;
            ed.note = None;
            let body = if ed.crlf {
                ed.text.replace('\n', "\r\n")
            } else {
                ed.text.clone()
            };
            let _ = self.tx.send(Cmd::Save(ed.path.clone(), body.into_bytes()));
        }
        if close {
            if ed.text != ed.orig {
                ed.closing = true;
            } else {
                self.editor = None;
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn pane(
        &mut self,
        ui: &mut egui::Ui,
        remote: bool,
        entries: &[Entry],
        path: &str,
        title: &str,
        subtitle: &str,
        ev: &mut Vec<Ev>,
    ) {
        let c = theme::c();
        let side = remote as usize;
        let real = remote || !self.local_dir.as_os_str().is_empty();
        let inner = ui.max_rect().shrink2(vec2(12.0, 6.0));
        ui.scope_builder(UiBuilder::new().max_rect(inner), |ui| {
            // Title: icon, name, who/where, then the tools.
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new(if remote { Icon::Server } else { Icon::Monitor }.unicode())
                        .font(theme::icons(16.0))
                        .color(c.accent),
                );
                ui.label(
                    egui::RichText::new(title)
                        .font(theme::semibold(theme::SIZE_BODY))
                        .color(c.text),
                );
                ui.label(
                    egui::RichText::new(subtitle)
                        .font(theme::body(theme::SIZE_SMALL))
                        .color(c.text_muted),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let (icon, tip) = if self.hide[side] {
                        (Icon::EyeOff, tr("Mostrar arquivos ocultos"))
                    } else {
                        (Icon::Eye, tr("Esconder arquivos ocultos"))
                    };
                    if theme::icon_button(ui, icon, tip).clicked() {
                        self.hide[side] = !self.hide[side];
                        self.sel[side].clear();
                    }
                    if theme::icon_button(ui, Icon::RefreshCw, tr("Atualizar")).clicked() {
                        ev.push(Ev::Refresh(remote));
                    }
                    if real && theme::icon_button(ui, Icon::ArrowUp, tr("Pasta acima")).clicked() {
                        ev.push(Ev::Up(remote));
                    }
                });
            });
            ui.add_space(4.0);
            // Path: shows where we are; type another one and press Enter to go there.
            let id = ui.make_persistent_id(("path", remote));
            if !ui.memory(|m| m.has_focus(id)) {
                self.path_text[side] = path.to_string();
            }
            let r = ui.add(
                theme::text_input(&mut self.path_text[side])
                    .id(id)
                    .hint_text(tr("Este computador"))
                    .desired_width(f32::INFINITY),
            );
            if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                let to = self.path_text[side].trim().to_string();
                if to != path {
                    ev.push(Ev::Goto(remote, to));
                }
            }
            ui.add_space(6.0);
            // Actions on the selected rows.
            let items = picked(&self.sel[side], entries);
            let n = items.len();
            ui.horizontal(|ui| {
                let (icon, text, tip) = if remote {
                    (Icon::ArrowLeft, tr("Baixar"), tr("Baixar para este computador"))
                } else {
                    (Icon::ArrowRight, tr("Enviar"), tr("Enviar para o servidor"))
                };
                let can = n > 0 && !self.local_dir.as_os_str().is_empty();
                let r = ui
                    .add_enabled_ui(can, |ui| theme::primary_button(ui, Some(icon), text))
                    .inner
                    .on_hover_text(tip);
                if r.clicked() {
                    ev.push(Ev::Transfer(remote, items.clone()));
                }
                ui.add_space(4.0);
                let tool = |ui: &mut egui::Ui, on: bool, text: &str| {
                    ui.add_enabled(
                        on,
                        egui::Button::new(egui::RichText::new(text).font(theme::body(theme::SIZE_SMALL)))
                            .frame_when_inactive(false)
                            .corner_radius(theme::RADIUS),
                    )
                    .clicked()
                };
                if tool(ui, real, tr("Nova pasta")) {
                    ev.push(Ev::Prompt(Prompt::NewDir {
                        remote,
                        name: String::new(),
                    }));
                }
                if tool(ui, real && n == 1, tr("Renomear")) {
                    ev.push(Ev::Prompt(Prompt::Rename {
                        remote,
                        old: items[0].0.clone(),
                        name: items[0].0.clone(),
                    }));
                }
                if remote && tool(ui, n > 0, tr("Permissões")) {
                    ev.push(Ev::Prompt(chmod_prompt(items.clone(), entries)));
                }
                if tool(ui, real && n > 0, tr("Excluir")) {
                    ev.push(Ev::Prompt(Prompt::Delete {
                        remote,
                        items: items.clone(),
                    }));
                }
            });
            ui.add_space(6.0);
            // Column header, with a "select all" box.
            let (hr, _) = ui.allocate_exact_size(vec2(ui.available_width(), 28.0), Sense::hover());
            ui.painter()
                .hline(hr.x_range(), hr.top(), Stroke::new(1.0, c.border));
            ui.painter()
                .hline(hr.x_range(), hr.bottom(), Stroke::new(1.0, c.border));
            let cols = Cols::new(hr, remote);
            let all = !entries.is_empty() && n == entries.len();
            let some = n > 0 && !all;
            if check(ui, hr, cols.check, all, some, ui.scope_id().with(("all", remote))) {
                self.sel[side] = if all {
                    HashSet::new()
                } else {
                    entries.iter().map(|e| e.name.clone()).collect()
                };
            }
            let mut heads = vec![
                (0u8, tr("Nome"), cols.name, Align2::LEFT_CENTER),
                (1, tr("Tamanho"), cols.size, Align2::RIGHT_CENTER),
                (2, tr("Modificado"), cols.modified, Align2::RIGHT_CENTER),
            ];
            if remote {
                heads.push((9, tr("Modo"), cols.mode, Align2::CENTER_CENTER));
            }
            for (i, label, x, align) in heads {
                let arrow = match (self.sort.0 == i, self.sort.1) {
                    (true, true) => " ▲",
                    (true, false) => " ▼",
                    _ => "",
                };
                let g = ui.painter().layout_no_wrap(
                    format!("{}{arrow}", label.to_uppercase()),
                    theme::semibold(11.0),
                    c.text_muted,
                );
                let r = align.anchor_size(pos2(x, hr.center().y), g.size());
                if i == 9 {
                    ui.painter().galley(r.min, g, c.text_muted);
                    continue;
                }
                let resp = ui.interact(
                    r.expand(4.0),
                    ui.scope_id().with(("col", remote, i)),
                    Sense::click(),
                );
                let color = if resp.hovered() { c.text } else { c.text_muted };
                ui.painter().galley(r.min, g, color);
                if resp.clicked() {
                    self.sort = if self.sort.0 == i {
                        (i, !self.sort.1)
                    } else {
                        (i, true)
                    };
                }
            }
            // Rows.
            let footer_h = 22.0;
            let list_h = (ui.available_height() - footer_h).max(ROW_H);
            if entries.is_empty() {
                let (r, _) =
                    ui.allocate_exact_size(vec2(ui.available_width(), list_h), Sense::hover());
                let msg = match (&self.local_err, remote) {
                    (Some(e), false) => e.clone(),
                    _ => tr("Pasta vazia").to_string(),
                };
                ui.painter().text(
                    r.center(),
                    Align2::CENTER_CENTER,
                    msg,
                    theme::body(theme::SIZE_BODY),
                    c.text_muted,
                );
            } else {
                egui::ScrollArea::vertical()
                    .id_salt(("rows", remote))
                    .max_height(list_h)
                    .min_scrolled_height(list_h)
                    .auto_shrink([false, false])
                    .show_rows(ui, ROW_H, entries.len(), |ui, range| {
                        for e in &entries[range] {
                            self.row(ui, remote, e, entries, ev);
                        }
                    });
            }
            // Footer: counts.
            let bytes: u64 = entries
                .iter()
                .filter(|e| self.sel[side].contains(&e.name))
                .map(|e| e.size)
                .sum();
            let text = if n == 0 {
                trf("{} itens", entries.len())
            } else {
                format!("{} · {}", trf("{} selecionados", n), human(bytes))
            };
            let (fr, _) =
                ui.allocate_exact_size(vec2(ui.available_width(), footer_h), Sense::hover());
            ui.painter()
                .hline(fr.x_range(), fr.top(), Stroke::new(1.0, c.border));
            ui.painter().text(
                pos2(fr.left(), fr.center().y + 2.0),
                Align2::LEFT_CENTER,
                text,
                theme::body(theme::SIZE_SMALL),
                c.text_muted,
            );
        });
    }

    fn row(&mut self, ui: &mut egui::Ui, remote: bool, e: &Entry, all: &[Entry], ev: &mut Vec<Ev>) {
        let c = theme::c();
        let side = remote as usize;
        let (r, resp) =
            ui.allocate_exact_size(vec2(ui.available_width(), ROW_H), Sense::click_and_drag());
        let selected = self.sel[side].contains(&e.name);
        let bg = if selected {
            c.row_selected
        } else if resp.hovered() {
            c.row_hover
        } else {
            Color32::TRANSPARENT
        };
        let p = ui.painter();
        p.rect_filled(r, CornerRadius::same(theme::RADIUS), bg);
        let cols = Cols::new(r, remote);
        let (icon, tint) = file_icon(e);
        p.text(
            pos2(cols.icon, r.center().y),
            Align2::CENTER_CENTER,
            icon.unicode(),
            theme::icons(16.0),
            tint,
        );
        let g = egui::WidgetText::from(e.name.as_str()).into_galley(
            ui,
            Some(egui::TextWrapMode::Truncate),
            (cols.name_end - cols.name).max(40.0),
            egui::FontSelection::FontId(theme::body(theme::SIZE_BODY)),
        );
        p.galley(pos2(cols.name, r.center().y - g.size().y / 2.0), g, c.text);
        if remote && e.mode != 0 {
            p.text(
                pos2(cols.mode, r.center().y),
                Align2::CENTER_CENTER,
                format!("{:o}", e.mode & 0o777),
                egui::FontId::monospace(theme::SIZE_SMALL),
                c.text_muted,
            );
        }
        if !e.dir {
            p.text(
                pos2(cols.size, r.center().y),
                Align2::RIGHT_CENTER,
                human(e.size),
                theme::body(theme::SIZE_SMALL),
                c.text_muted,
            );
        }
        if e.mtime > 0 {
            p.text(
                pos2(cols.modified, r.center().y),
                Align2::RIGHT_CENTER,
                crate::date(e.mtime),
                theme::body(theme::SIZE_SMALL),
                c.text_muted,
            );
        }
        // The box adds or removes this row without touching the others.
        if check(ui, r, cols.check, selected, false, ui.scope_id().with(("row", remote, &e.name))) {
            if !self.sel[side].remove(&e.name) {
                self.sel[side].insert(e.name.clone());
            }
        }
        if resp.clicked() {
            if ui.input(|i| i.modifiers.command) {
                if !self.sel[side].remove(&e.name) {
                    self.sel[side].insert(e.name.clone());
                }
            } else {
                self.sel[side] = HashSet::from([e.name.clone()]);
            }
        }
        if resp.double_clicked() {
            if e.dir {
                ev.push(Ev::Open(remote, e.name.clone()));
            } else {
                if remote && is_text(&e.name) && e.size <= EDIT_MAX {
                    ev.push(Ev::Edit(e.name.clone()));
                } else {
                    ev.push(Ev::Transfer(remote, vec![(e.name.clone(), false)]));
                }
            }
        }
        if resp.drag_started() {
            if !selected {
                self.sel[side] = HashSet::from([e.name.clone()]);
            }
            resp.dnd_set_drag_payload(Drag {
                remote,
                items: picked(&self.sel[side], all),
            });
        }
        resp.context_menu(|ui| {
            if !self.sel[side].contains(&e.name) {
                self.sel[side] = HashSet::from([e.name.clone()]);
            }
            let items = picked(&self.sel[side], all);
            let label = if remote {
                theme::with_icon(Icon::ArrowLeft, tr("Baixar para este computador"))
            } else {
                theme::with_icon(Icon::ArrowRight, tr("Enviar para o servidor"))
            };
            if (remote || !self.local_dir.as_os_str().is_empty()) && ui.button(label).clicked() {
                ev.push(Ev::Transfer(remote, items.clone()));
            }
            if items.len() == 1
                && ui
                    .button(theme::with_icon(Icon::Pencil, tr("Renomear")))
                    .clicked()
            {
                ev.push(Ev::Prompt(Prompt::Rename {
                    remote,
                    old: e.name.clone(),
                    name: e.name.clone(),
                }));
            }
            if remote
                && !e.dir
                && items.len() == 1
                && ui
                    .button(theme::with_icon(Icon::FilePen, tr("Editar/Visualizar")))
                    .clicked()
            {
                ev.push(Ev::Edit(e.name.clone()));
            }
            ui.separator();
            if ui
                .button(theme::with_icon(Icon::FolderPlus, tr("Nova pasta")))
                .clicked()
            {
                ev.push(Ev::Prompt(Prompt::NewDir {
                    remote,
                    name: String::new(),
                }));
            }
            if ui
                .button(theme::with_icon(Icon::Trash2, tr("Excluir")))
                .clicked()
            {
                ev.push(Ev::Prompt(Prompt::Delete { remote, items }));
            }
        });
    }

    fn jobs(&mut self, ui: &mut egui::Ui, jobs: &[Arc<Job>]) {
        let c = theme::c();
        let rect = ui.max_rect();
        ui.painter().rect(
            rect,
            theme::RADIUS_LG,
            c.panel,
            Stroke::new(1.0, c.border),
            StrokeKind::Inside,
        );
        let active = jobs
            .iter()
            .filter(|j| matches!(j.state(), JobState::Running | JobState::Waiting))
            .count();
        // Header: title, count, "clear finished".
        let head = Rect::from_min_size(
            rect.min + vec2(14.0, 0.0),
            vec2(rect.width() - 28.0, JOBS_HEAD),
        );
        let p = ui.painter();
        let title = p.layout_no_wrap(
            tr("Transferências").into(),
            theme::semibold(theme::SIZE_BODY),
            c.text,
        );
        let tw = title.size().x;
        p.galley(
            pos2(head.left(), head.center().y - title.size().y / 2.0),
            title,
            c.text,
        );
        if active > 0 {
            p.text(
                pos2(head.left() + tw + 10.0, head.center().y),
                Align2::LEFT_CENTER,
                trf("{} em andamento", active),
                theme::body(theme::SIZE_SMALL),
                c.text_muted,
            );
        }
        if active < jobs.len() {
            let b = Rect::from_min_max(
                pos2(head.right() - 130.0, head.top() + 6.0),
                pos2(head.right(), head.bottom() - 6.0),
            );
            let r = ui.put(
                b,
                egui::Button::new(tr("Limpar concluídas"))
                    .small()
                    .frame(false),
            );
            if r.clicked() {
                self.st
                    .lock()
                    .unwrap()
                    .jobs
                    .retain(|j| matches!(j.state(), JobState::Running | JobState::Waiting));
            }
        }
        let list = Rect::from_min_max(
            pos2(rect.left() + 8.0, head.bottom()),
            rect.max - vec2(8.0, 8.0),
        );
        ui.scope_builder(UiBuilder::new().max_rect(list), |ui| {
            egui::ScrollArea::vertical()
                .id_salt("jobs")
                .auto_shrink([false, false])
                .min_scrolled_height(0.0)
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 4.0;
                    for j in jobs.iter().rev() {
                        let (r, _) = ui.allocate_exact_size(
                            vec2(ui.available_width(), JOB_ROW),
                            Sense::hover(),
                        );
                        let p = ui.painter();
                        p.rect_filled(r, CornerRadius::same(theme::RADIUS), c.card_hover);
                        let state = j.state();
                        let (total, done) = (j.total.load(Relaxed), j.done.load(Relaxed));
                        let frac = match state {
                            JobState::Done => 1.0,
                            _ if total == 0 => 0.0,
                            _ => done as f32 / total as f32,
                        };
                        let (bar, line) = match &state {
                            JobState::Waiting => {
                                (c.border_strong, tr("Aguardando a vez").to_string())
                            }
                            JobState::Running => {
                                let secs = j
                                    .started
                                    .lock()
                                    .unwrap()
                                    .map_or(0.0, |t| t.elapsed().as_secs_f64());
                                let speed = if secs > 0.5 { done as f64 / secs } else { 0.0 };
                                let eta = if speed > 0.0 {
                                    (total.saturating_sub(done) as f64 / speed) as u64
                                } else {
                                    0
                                };
                                (
                                    c.accent,
                                    format!(
                                        "{} / {} · {}/s · ~{}",
                                        human(done),
                                        human(total),
                                        human(speed as u64),
                                        secs_label(eta)
                                    ),
                                )
                            }
                            JobState::Done => (c.success, trf("Concluído · {}", human(total))),
                            JobState::Failed(e) => (c.danger, e.clone()),
                            JobState::Canceled => (c.border_strong, tr("Cancelado").to_string()),
                        };
                        // Direction badge, tinted by state.
                        let badge = pos2(r.left() + 20.0, r.center().y);
                        p.circle_filled(badge, 13.0, c.row_selected);
                        let glyph = match state {
                            JobState::Done => Icon::Check,
                            JobState::Failed(_) => Icon::TriangleAlert,
                            _ if j.up => Icon::ArrowUp,
                            _ => Icon::ArrowDown,
                        };
                        p.text(
                            badge,
                            Align2::CENTER_CENTER,
                            glyph.unicode(),
                            theme::icons(13.0),
                            bar,
                        );
                        // Right column: percent, then the cancel button while it runs.
                        let busy = matches!(state, JobState::Running | JobState::Waiting);
                        let right = r.right() - if busy { 40.0 } else { 12.0 };
                        p.text(
                            pos2(right, r.top() + 14.0),
                            Align2::RIGHT_CENTER,
                            format!("{}%", (frac * 100.0) as u32),
                            theme::semibold(theme::SIZE_SMALL),
                            if busy { c.text } else { c.text_muted },
                        );
                        let x = r.left() + 42.0;
                        let name_w = right - x - 48.0;
                        let name = p.layout(
                            j.name.clone(),
                            theme::body(theme::SIZE_BODY),
                            c.text,
                            name_w,
                        );
                        let name = if name.rows.len() > 1 {
                            p.layout_no_wrap(
                                ellipsize(&j.name, name_w / 7.0),
                                theme::body(theme::SIZE_BODY),
                                c.text,
                            )
                        } else {
                            name
                        };
                        p.galley(pos2(x, r.top() + 14.0 - name.size().y / 2.0), name, c.text);
                        let track = Rect::from_min_max(
                            pos2(x, r.top() + 26.0),
                            pos2(right, r.top() + 31.0),
                        );
                        p.rect_filled(track, CornerRadius::same(3), c.border);
                        let mut fill = track;
                        fill.set_width(track.width() * frac.clamp(0.0, 1.0));
                        p.rect_filled(fill, CornerRadius::same(3), bar);
                        p.text(
                            pos2(x, r.bottom() - 10.0),
                            Align2::LEFT_CENTER,
                            line,
                            theme::body(theme::SIZE_SMALL),
                            if matches!(state, JobState::Failed(_)) {
                                c.danger
                            } else {
                                c.text_muted
                            },
                        );
                        if busy {
                            let xr = Rect::from_center_size(
                                pos2(r.right() - 18.0, r.top() + 14.0),
                                vec2(24.0, 24.0),
                            );
                            let resp = ui
                                .interact(
                                    xr,
                                    ui.scope_id().with(Arc::as_ptr(j) as usize),
                                    Sense::click(),
                                )
                                .on_hover_text(tr("Cancelar"));
                            if resp.hovered() {
                                ui.painter().rect_filled(
                                    xr,
                                    CornerRadius::same(theme::RADIUS),
                                    c.panel,
                                );
                            }
                            ui.painter().text(
                                xr.center(),
                                Align2::CENTER_CENTER,
                                Icon::X.unicode(),
                                theme::icons(14.0),
                                c.text_muted,
                            );
                            if resp.clicked() {
                                j.cancel.store(true, Relaxed);
                            }
                        }
                    }
                });
        });
    }

    fn prompt_ui(&mut self, ctx: &egui::Context, cwd: &str) {
        let Some(prompt) = &mut self.prompt else {
            return;
        };
        let mut done = None;
        egui::Modal::new(egui::Id::new("sftp_prompt")).show(ctx, |ui| {
            ui.set_width(340.0);
            let title = match prompt {
                Prompt::NewDir { .. } => tr("Nova pasta"),
                Prompt::Rename { .. } => tr("Renomear"),
                Prompt::Delete { .. } => tr("Excluir"),
                Prompt::Chmod { .. } => tr("Permissões"),
            };
            ui.label(egui::RichText::new(title).font(theme::semibold(theme::SIZE_TITLE)));
            ui.add_space(8.0);
            match prompt {
                Prompt::NewDir { name, .. } | Prompt::Rename { name, .. } => {
                    let r = ui.add(theme::text_input(name).desired_width(f32::INFINITY));
                    r.request_focus();
                    let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if theme::primary_button(ui, None, tr("Salvar")).clicked() || enter {
                            done = Some(true);
                        }
                        if theme::secondary_button(ui, None, tr("Cancelar")).clicked() {
                            done = Some(false);
                        }
                    });
                }
                Prompt::Delete { items, .. } => {
                    let what = if items.len() == 1 {
                        items[0].0.clone()
                    } else {
                        trf("{} itens", items.len())
                    };
                    ui.label(trf(
                        "Excluir {} para sempre? Pastas são apagadas com tudo o que têm dentro.",
                        what,
                    ));
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if theme::primary_button(ui, Some(Icon::Trash2), tr("Excluir")).clicked() {
                            done = Some(true);
                        }
                        if theme::secondary_button(ui, None, tr("Cancelar")).clicked() {
                            done = Some(false);
                        }
                    });
                }
                Prompt::Chmod { items, mode } => {
                    if items.len() > 1 {
                        ui.label(trf("{} itens", items.len()));
                    } else if let Some((n, _)) = items.first() {
                        ui.label(egui::RichText::new(n).color(theme::c().text_muted));
                    }
                    ui.add_space(8.0);
                    // Read/write/run boxes for owner, group and others, kept in step with the octal field.
                    let mut bits = parse_mode(mode).unwrap_or(0);
                    let before = bits;
                    egui::Grid::new("chmod_grid")
                        .spacing(vec2(18.0, 6.0))
                        .show(ui, |ui| {
                            ui.label("");
                            for h in [tr("Ler"), tr("Gravar"), tr("Executar")] {
                                ui.label(egui::RichText::new(h).color(theme::c().text_muted));
                            }
                            ui.end_row();
                            for (who, shift) in [(tr("Dono"), 6), (tr("Grupo"), 3), (tr("Outros"), 0)] {
                                ui.label(who);
                                for bit in [4u32, 2, 1] {
                                    let m = bit << shift;
                                    let mut on = bits & m != 0;
                                    if ui.checkbox(&mut on, "").changed() {
                                        bits ^= m;
                                    }
                                }
                                ui.end_row();
                            }
                        });
                    if bits != before {
                        *mode = format!("{bits:03o}");
                    }
                    ui.add_space(8.0);
                    let ok = parse_mode(mode).is_some();
                    ui.horizontal(|ui| {
                        ui.label(tr("Modo"));
                        let r = ui.add(
                            theme::text_input(mode)
                                .desired_width(70.0)
                                .font(egui::FontId::monospace(theme::SIZE_BODY)),
                        );
                        if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) && ok {
                            done = Some(true);
                        }
                    });
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        let save = ui
                            .add_enabled_ui(ok, |ui| theme::primary_button(ui, None, tr("Salvar")))
                            .inner;
                        if save.clicked() {
                            done = Some(true);
                        }
                        if theme::secondary_button(ui, None, tr("Cancelar")).clicked() {
                            done = Some(false);
                        }
                    });
                }
            }
            if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                done = Some(false);
            }
        });
        let Some(ok) = done else { return };
        let prompt = self.prompt.take().unwrap();
        if !ok {
            return;
        }
        let bad = |n: &str| n.trim().is_empty() || n.contains(['/', '\\']);
        match prompt {
            Prompt::NewDir { remote: true, name } if !bad(&name) => {
                self.send(Cmd::Mkdir(rjoin(cwd, name.trim())))
            }
            Prompt::Rename {
                remote: true,
                old,
                name,
            } if !bad(&name) => self.send(Cmd::Rename(rjoin(cwd, &old), rjoin(cwd, name.trim()))),
            Prompt::Delete {
                remote: true,
                items,
            } => {
                for (n, dir) in items {
                    self.send(Cmd::Delete(rjoin(cwd, &n), dir));
                }
            }
            Prompt::Chmod { items, mode } => {
                if let Some(m) = parse_mode(&mode) {
                    for (n, _) in items {
                        self.send(Cmd::Chmod(rjoin(cwd, &n), m));
                    }
                }
            }
            Prompt::NewDir {
                remote: false,
                name,
            } if !bad(&name) => {
                let r = std::fs::create_dir(self.local_path(name.trim()));
                self.after_local(r);
            }
            Prompt::Rename {
                remote: false,
                old,
                name,
            } if !bad(&name) => {
                let r = std::fs::rename(self.local_path(&old), self.local_path(name.trim()));
                self.after_local(r);
            }
            Prompt::Delete {
                remote: false,
                items,
            } => {
                for (n, dir) in items {
                    let p = self.local_path(&n);
                    let r = if dir {
                        std::fs::remove_dir_all(p)
                    } else {
                        std::fs::remove_file(p)
                    };
                    if r.is_err() {
                        self.after_local(r);
                        return;
                    }
                }
                self.reload_local();
            }
            _ => {}
        }
    }

    fn after_local(&mut self, r: std::io::Result<()>) {
        self.reload_local();
        if let Err(e) = r {
            self.local_err = Some(e.to_string());
        }
    }
}

enum Ev {
    Open(bool, String),
    Goto(bool, String),
    Up(bool),
    Refresh(bool),
    Transfer(bool, Vec<(String, bool)>),
    Prompt(Prompt),
    /// Open a server file in the editor.
    Edit(String),
}

/// Cuts a long name to about `chars` characters, keeping the end (the extension).
fn ellipsize(name: &str, chars: f32) -> String {
    let max = (chars as usize).max(8);
    let n = name.chars().count();
    if n <= max {
        return name.to_string();
    }
    let tail: String = name.chars().skip(n - max / 3).collect();
    let head: String = name.chars().take(max - max / 3 - 1).collect();
    format!("{head}…{tail}")
}

/// Char indexes where `needle` starts in `hay`, ignoring case.
fn find_all(hay: &str, needle: &str) -> Vec<usize> {
    let low = |c: char| c.to_lowercase().next().unwrap_or(c);
    let h: Vec<char> = hay.chars().map(low).collect();
    let n: Vec<char> = needle.chars().map(low).collect();
    if n.is_empty() || n.len() > h.len() {
        return Vec::new();
    }
    (0..=h.len() - n.len()).filter(|&i| h[i..i + n.len()] == n[..]).collect()
}

/// Files the editor opens on double-click: known text types, or no extension (hosts, .bashrc).
fn is_text(name: &str) -> bool {
    let ext = match name.trim_start_matches('.').rsplit_once('.') {
        None => return true,
        Some((_, x)) => x.to_ascii_lowercase(),
    };
    matches!(
        ext.as_str(),
        "txt"
            | "log"
            | "md"
            | "conf"
            | "cfg"
            | "ini"
            | "csv"
            | "sh"
            | "bash"
            | "py"
            | "js"
            | "ts"
            | "json"
            | "yml"
            | "yaml"
            | "toml"
            | "xml"
            | "html"
            | "css"
            | "sql"
            | "env"
            | "service"
            | "properties"
            | "php"
            | "rb"
            | "pl"
            | "rs"
            | "go"
            | "ps1"
    )
}

// ---------- drawing helpers ----------

/// x positions of the table columns inside a row or the header.
struct Cols {
    check: f32,
    icon: f32,
    name: f32,
    /// Where the name must stop.
    name_end: f32,
    mode: f32,
    size: f32,
    modified: f32,
}

impl Cols {
    fn new(r: Rect, remote: bool) -> Self {
        let modified = r.right() - 8.0;
        let size = modified - 124.0;
        let mode = size - 92.0;
        Self {
            check: r.left() + 12.0,
            icon: r.left() + 38.0,
            name: r.left() + 56.0,
            name_end: if remote { mode - 30.0 } else { size - 76.0 },
            mode,
            size,
            modified,
        }
    }
}

/// A small check box centred at (x, middle of `row`). True when clicked.
fn check(ui: &mut egui::Ui, row: Rect, x: f32, on: bool, partly: bool, id: egui::Id) -> bool {
    let c = theme::c();
    let r = Rect::from_center_size(pos2(x, row.center().y), vec2(16.0, 16.0));
    let resp = ui.interact(r.expand(4.0), id, Sense::click());
    let p = ui.painter();
    if on || partly {
        p.rect_filled(r, 4, c.accent);
        let mark = if on { Icon::Check } else { Icon::Minus };
        p.text(r.center(), Align2::CENTER_CENTER, mark.unicode(), theme::icons(12.0), c.on_accent);
    } else {
        let stroke = if resp.hovered() { c.accent } else { c.border_strong };
        p.rect(r, 4, Color32::TRANSPARENT, Stroke::new(1.0, stroke), StrokeKind::Inside);
    }
    resp.clicked()
}

/// "Permissions" dialog for the picked rows, starting from the first one's mode.
fn chmod_prompt(items: Vec<(String, bool)>, all: &[Entry]) -> Prompt {
    let mode = items
        .first()
        .and_then(|(n, _)| all.iter().find(|e| &e.name == n))
        .map_or(0o644, |e| e.mode & 0o777);
    Prompt::Chmod {
        items,
        mode: format!("{mode:03o}"),
    }
}

/// Octal text like "755" as permission bits; None when it isn't valid.
fn parse_mode(s: &str) -> Option<u32> {
    let s = s.trim();
    (!s.is_empty() && s.len() <= 4)
        .then(|| u32::from_str_radix(s, 8).ok())
        .flatten()
}

fn drop_hint(ui: &egui::Ui, r: Rect, text: &str) {
    let c = theme::c();
    let p = ui.ctx().layer_painter(egui::LayerId::new(
        egui::Order::Foreground,
        egui::Id::new("sftp_drop"),
    ));
    p.rect(
        r,
        theme::RADIUS_LG,
        c.accent.gamma_multiply(0.12),
        Stroke::new(2.0, c.accent),
        StrokeKind::Inside,
    );
    p.text(
        r.center(),
        Align2::CENTER_CENTER,
        text,
        theme::semibold(theme::SIZE_TITLE),
        c.accent,
    );
}

fn file_icon(e: &Entry) -> (Icon, Color32) {
    let c = theme::c();
    if e.dir {
        return (Icon::Folder, c.accent);
    }
    let ext = e
        .name
        .rsplit_once('.')
        .map(|(_, x)| x.to_ascii_lowercase())
        .unwrap_or_default();
    let icon = match ext.as_str() {
        "zip" | "gz" | "tgz" | "tar" | "7z" | "rar" | "bz2" | "xz" => Icon::FileArchive,
        "png" | "jpg" | "jpeg" | "gif" | "svg" | "webp" | "bmp" | "ico" => Icon::FileImage,
        "rs" | "py" | "js" | "ts" | "sh" | "ps1" | "json" | "yml" | "yaml" | "toml" | "html"
        | "css" | "sql" | "xml" => Icon::FileCode,
        "txt" | "log" | "md" | "conf" | "cfg" | "ini" | "csv" => Icon::FileText,
        _ => Icon::File,
    };
    (icon, c.text_muted)
}

fn picked(sel: &HashSet<String>, all: &[Entry]) -> Vec<(String, bool)> {
    all.iter()
        .filter(|e| sel.contains(&e.name))
        .map(|e| (e.name.clone(), e.dir))
        .collect()
}

fn sort(v: &mut [Entry], (col, asc): (u8, bool)) {
    v.sort_by(|a, b| {
        let o = match col {
            1 => a.size.cmp(&b.size),
            2 => a.mtime.cmp(&b.mtime),
            _ => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
        };
        b.dir.cmp(&a.dir).then(if asc { o } else { o.reverse() })
    });
}

fn whoami() -> String {
    std::env::var("COMPUTERNAME").unwrap_or_default()
}

fn human(b: u64) -> String {
    const U: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let (mut f, mut i) = (b as f64, 0);
    while f >= 1024.0 && i < 4 {
        f /= 1024.0;
        i += 1;
    }
    match i {
        0 => format!("{b} B"),
        _ if f < 10.0 => format!("{f:.1} {}", U[i]),
        _ => format!("{f:.0} {}", U[i]),
    }
}

fn secs_label(s: u64) -> String {
    match s {
        0..60 => format!("{s} s"),
        60..3600 => format!("{} min", s / 60),
        _ => format!("{} h {} min", s / 3600, s % 3600 / 60),
    }
}

// ---------- paths ----------

fn rjoin(dir: &str, name: &str) -> String {
    if dir.ends_with('/') {
        format!("{dir}{name}")
    } else {
        format!("{dir}/{name}")
    }
}

fn rparent(p: &str) -> String {
    match p.trim_end_matches('/').rsplit_once('/') {
        Some(("", _)) | None => "/".into(),
        Some((a, _)) => a.into(),
    }
}

fn read_local(dir: &Path) -> Result<Vec<Entry>, String> {
    if dir.as_os_str().is_empty() {
        return Ok((b'A'..=b'Z')
            .map(|c| format!("{}:", c as char))
            .filter(|d| Path::new(&format!("{d}\\")).exists())
            .map(|name| Entry {
                name,
                dir: true,
                size: 0,
                mtime: 0,
                mode: 0,
            })
            .collect());
    }
    let rd = std::fs::read_dir(dir).map_err(|e| e.to_string())?;
    Ok(rd
        .flatten()
        .map(|e| {
            let m = e.metadata().ok();
            Entry {
                name: e.file_name().to_string_lossy().into(),
                dir: m.as_ref().is_some_and(|m| m.is_dir()),
                size: m.as_ref().map_or(0, |m| m.len()),
                mtime: m
                    .and_then(|m| m.modified().ok())
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_secs()),
                mode: 0,
            }
        })
        .collect())
}

// ---------- worker ----------

fn es(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn spawn(
    ctx: &egui::Context,
    host: &str,
    port: u16,
    user: &str,
    pass: Option<String>,
    st: Arc<Mutex<Remote>>,
) -> mpsc::UnboundedSender<Cmd> {
    let (tx, rx) = mpsc::unbounded_channel();
    let (ctx, host, user) = (ctx.clone(), host.to_string(), user.to_string());
    std::thread::spawn(move || {
        let rt = match tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
        {
            Ok(rt) => rt,
            Err(e) => {
                st.lock().unwrap().link = Link::Failed(e.to_string());
                return;
            }
        };
        rt.block_on(run(ctx, host, port, user, pass, st, rx));
    });
    tx
}

struct Handler {
    host: String,
    port: u16,
    changed: Arc<AtomicBool>,
}

impl russh::client::Handler for Handler {
    type Error = russh::Error;

    async fn check_server_key(&mut self, k: &PublicKeyOrCertificate) -> Result<bool, Self::Error> {
        let PublicKeyOrCertificate::PublicKey { key, .. } = k else {
            return Ok(false);
        };
        // Same known_hosts file as ssh.exe: a new host is learned, a changed key is refused.
        Ok(match keys::check_known_hosts(&self.host, self.port, key) {
            Ok(true) => true,
            Err(keys::Error::KeyChanged { .. }) => {
                self.changed.store(true, Relaxed);
                false
            }
            // shortcut: an unreadable known_hosts counts as "new host", like ssh's accept-new.
            _ => {
                let _ = keys::known_hosts::learn_known_hosts(&self.host, self.port, key);
                true
            }
        })
    }
}

type Conn = (russh::client::Handle<Handler>, SftpSession);

async fn connect(host: &str, port: u16, user: &str, pass: Option<String>) -> Result<Conn, String> {
    let changed = Arc::new(AtomicBool::new(false));
    let h = Handler {
        host: host.into(),
        port,
        changed: changed.clone(),
    };
    let cfg = Arc::new(russh::client::Config::default());
    let mut s = match russh::client::connect(cfg, (host, port), h).await {
        Ok(s) => s,
        Err(_) if changed.load(Relaxed) => {
            return Err(tr("A chave deste servidor mudou desde a última conexão. Por segurança, a conexão foi recusada. Se a troca foi esperada, remova a linha dele no arquivo known_hosts da pasta .ssh do seu usuário.").into());
        }
        Err(e) => return Err(e.to_string()),
    };
    // Like ssh.exe: no user in the connection means the Windows user.
    let win_user = std::env::var("USERNAME").unwrap_or_default();
    let user = if user.is_empty() {
        win_user.as_str()
    } else {
        user
    };
    let mut ok = false;
    if let Some(p) = &pass {
        ok = s
            .authenticate_password(user, p.clone())
            .await
            .map_err(es)?
            .success();
        // Many servers only take the password through keyboard-interactive (what ssh.exe uses).
        if !ok {
            let mut r = s
                .authenticate_keyboard_interactive_start(user, None)
                .await
                .map_err(es)?;
            // A few rounds at most: some servers send an empty round before the password one.
            for _ in 0..4 {
                match r {
                    KbdReply::Success => {
                        ok = true;
                        break;
                    }
                    KbdReply::Failure { .. } => break,
                    KbdReply::InfoRequest { prompts, .. } => {
                        let answers = prompts.iter().map(|_| p.clone()).collect();
                        r = s
                            .authenticate_keyboard_interactive_respond(answers)
                            .await
                            .map_err(es)?;
                    }
                }
            }
        }
    }
    // Keys loaded in the Windows OpenSSH agent.
    if !ok {
        if let Ok(mut agent) =
            keys::agent::client::AgentClient::connect_named_pipe(r"\\.\pipe\openssh-ssh-agent")
                .await
        {
            let hash = s.best_supported_rsa_hash().await.map_err(es)?.flatten();
            for id in agent.request_identities().await.unwrap_or_default() {
                let keys::agent::AgentIdentity::PublicKey { key, .. } = id else {
                    continue;
                };
                if let Ok(r) = s
                    .authenticate_publickey_with(user, key, hash, &mut agent)
                    .await
                {
                    if r.success() {
                        ok = true;
                        break;
                    }
                }
            }
        }
    }
    if !ok {
        let dir = std::env::var_os("USERPROFILE")
            .map(PathBuf::from)
            .unwrap_or_default()
            .join(".ssh");
        let hash = s.best_supported_rsa_hash().await.map_err(es)?.flatten();
        for f in ["id_ed25519", "id_ecdsa", "id_rsa"] {
            let Ok(k) = keys::load_secret_key(dir.join(f), None) else {
                continue;
            };
            let key = PrivateKeyWithHashAlg::new(Arc::new(k), hash);
            if s.authenticate_publickey(user, key)
                .await
                .map_err(es)?
                .success()
            {
                ok = true;
                break;
            }
        }
    }
    if !ok {
        return Err(tr(
            "O servidor recusou o login. Confira o usuário e a senha salva na conexão.",
        )
        .into());
    }
    let ch = s.channel_open_session().await.map_err(es)?;
    ch.request_subsystem(true, "sftp").await.map_err(es)?;
    let sftp = SftpSession::new(ch.into_stream()).await.map_err(es)?;
    Ok((s, sftp))
}

async fn run(
    ctx: egui::Context,
    host: String,
    port: u16,
    user: String,
    pass: Option<String>,
    st: Arc<Mutex<Remote>>,
    mut rx: mpsc::UnboundedReceiver<Cmd>,
) {
    let (_handle, sftp) = match connect(&host, port, &user, pass).await {
        Ok(v) => v,
        Err(e) => {
            st.lock().unwrap().link = Link::Failed(e);
            ctx.request_repaint();
            return;
        }
    };
    let sftp = Arc::new(sftp);
    let home = sftp.canonicalize(".").await.unwrap_or_else(|_| "/".into());
    st.lock().unwrap().link = Link::Ready;
    list(&sftp, &st, home).await;
    ctx.request_repaint();
    // Two transfers at a time; the rest wait their turn.
    let slots = Arc::new(Semaphore::new(2));
    while let Some(cmd) = rx.recv().await {
        let mut changed = true;
        let res = match cmd {
            Cmd::List(p) => {
                changed = false;
                list(&sftp, &st, p).await;
                Ok(())
            }
            Cmd::Mkdir(p) => sftp.create_dir(p).await.map_err(es),
            Cmd::Chmod(p, m) => {
                let attrs = russh_sftp::protocol::FileAttributes {
                    permissions: Some(m),
                    ..Default::default()
                };
                sftp.set_metadata(p, attrs).await.map_err(es)
            }
            Cmd::Rename(a, b) => sftp.rename(a, b).await.map_err(es),
            Cmd::Delete(p, true) => remove_tree(&sftp, p).await,
            Cmd::Delete(p, false) => sftp.remove_file(p).await.map_err(es),
            Cmd::Open(p) => {
                changed = false;
                let r = read_text(&sftp, &p).await.map(|t| (p, t));
                st.lock().unwrap().opened = Some(r);
                Ok(())
            }
            Cmd::Save(p, data) => {
                let r = sftp.write(p, &data).await.map_err(es);
                st.lock().unwrap().saved = Some(r);
                Ok(())
            }
            Cmd::Upload(local, rdir) => {
                changed = false;
                let name = local
                    .file_name()
                    .map_or_else(String::new, |n| n.to_string_lossy().into());
                let job = new_job(&st, &name, true);
                let (sftp, st, ctx, slots) = (sftp.clone(), st.clone(), ctx.clone(), slots.clone());
                tokio::spawn(async move {
                    let _slot = slots.acquire_owned().await;
                    let r = upload(&sftp, &local, &rjoin(&rdir, &name), &job).await;
                    finish(&job, r, &st);
                    let cwd = st.lock().unwrap().cwd.clone();
                    if cwd == rdir {
                        list(&sftp, &st, cwd).await;
                    }
                    ctx.request_repaint();
                });
                Ok(())
            }
            Cmd::Download(remote, dir, ldir) => {
                changed = false;
                let name = remote.rsplit('/').next().unwrap_or_default().to_string();
                let job = new_job(&st, &name, false);
                let (sftp, st, ctx, slots) = (sftp.clone(), st.clone(), ctx.clone(), slots.clone());
                tokio::spawn(async move {
                    let _slot = slots.acquire_owned().await;
                    let r = download(&sftp, &remote, dir, &ldir.join(&name), &job).await;
                    finish(&job, r, &st);
                    ctx.request_repaint();
                });
                Ok(())
            }
        };
        if changed {
            // Something changed in the open folder: show it.
            let cwd = st.lock().unwrap().cwd.clone();
            list(&sftp, &st, cwd).await;
        }
        if let Err(e) = res {
            st.lock().unwrap().error = Some(e);
        }
        ctx.request_repaint();
    }
}

async fn list(sftp: &SftpSession, st: &Mutex<Remote>, path: String) {
    match read_remote(sftp, &path).await {
        Ok(v) => {
            let mut s = st.lock().unwrap();
            s.cwd = path;
            s.entries = v;
        }
        Err(e) => st.lock().unwrap().error = Some(e),
    }
}

async fn read_remote(sftp: &SftpSession, path: &str) -> Result<Vec<Entry>, String> {
    let rd = sftp.read_dir(path.to_string()).await.map_err(es)?;
    Ok(rd
        .filter(|e| e.file_name() != "." && e.file_name() != "..")
        .map(|e| {
            let m = e.metadata();
            Entry {
                name: e.file_name(),
                dir: e.file_type().is_dir(),
                size: m.size.unwrap_or(0),
                mtime: m.mtime.map_or(0, u64::from),
                mode: m.permissions.unwrap_or(0),
            }
        })
        .collect())
}

/// A server file as text for the editor: refuses big and binary files.
async fn read_text(sftp: &SftpSession, path: &str) -> Result<String, String> {
    let size = sftp
        .metadata(path.to_string())
        .await
        .map_err(es)?
        .size
        .unwrap_or(0);
    if size > EDIT_MAX {
        return Err(trf(
            "O arquivo tem {}; o editor abre até 2 MB.",
            human(size),
        ));
    }
    let bytes = sftp.read(path.to_string()).await.map_err(es)?;
    match String::from_utf8(bytes) {
        Ok(t) if !t.contains('\0') => Ok(t),
        _ => Err(tr("Este arquivo não é texto UTF-8 e não pode ser editado aqui.").into()),
    }
}

async fn remove_tree(sftp: &SftpSession, path: String) -> Result<(), String> {
    for e in read_remote(sftp, &path).await? {
        let p = rjoin(&path, &e.name);
        if e.dir {
            Box::pin(remove_tree(sftp, p)).await?;
        } else {
            sftp.remove_file(p).await.map_err(es)?;
        }
    }
    sftp.remove_dir(path).await.map_err(es)
}

fn new_job(st: &Mutex<Remote>, name: &str, up: bool) -> Arc<Job> {
    let job = Arc::new(Job {
        name: name.into(),
        up,
        total: AtomicU64::new(0),
        done: AtomicU64::new(0),
        cancel: AtomicBool::new(false),
        state: Mutex::new(JobState::Waiting),
        started: Mutex::new(None),
    });
    st.lock().unwrap().jobs.push(job.clone());
    job
}

fn finish(job: &Job, r: Result<(), String>, st: &Mutex<Remote>) {
    job.set(match r {
        Ok(()) => JobState::Done,
        Err(e) if e == CANCELED => JobState::Canceled,
        Err(e) => JobState::Failed(e),
    });
    st.lock().unwrap().finished += 1;
}

fn begin(job: &Job, total: u64) -> Result<(), String> {
    if job.cancel.load(Relaxed) {
        return Err(CANCELED.into());
    }
    job.total.store(total, Relaxed);
    *job.started.lock().unwrap() = Some(Instant::now());
    job.set(JobState::Running);
    Ok(())
}

/// Every file under `p` (or `p` itself), with where it goes on the server.
fn walk_local(
    p: &Path,
    to: String,
    files: &mut Vec<(PathBuf, String)>,
    dirs: &mut Vec<String>,
    total: &mut u64,
) {
    if p.is_dir() {
        dirs.push(to.clone());
        for e in std::fs::read_dir(p).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            walk_local(&e.path(), rjoin(&to, &name), files, dirs, total);
        }
    } else {
        *total += p.metadata().map_or(0, |m| m.len());
        files.push((p.to_path_buf(), to));
    }
}

async fn upload(sftp: &SftpSession, local: &Path, to: &str, job: &Job) -> Result<(), String> {
    let (mut files, mut dirs, mut total) = (Vec::new(), Vec::new(), 0);
    walk_local(local, to.to_string(), &mut files, &mut dirs, &mut total);
    begin(job, total)?;
    for d in dirs {
        // Already there is fine.
        let _ = sftp.create_dir(d).await;
    }
    for (from, to) in files {
        let mut f = tokio::fs::File::open(&from).await.map_err(es)?;
        let mut out = sftp.create(to).await.map_err(es)?;
        copy(&mut f, &mut out, job).await?;
        out.shutdown().await.map_err(es)?;
    }
    Ok(())
}

async fn walk_remote(
    sftp: &SftpSession,
    from: String,
    dir: bool,
    to: PathBuf,
    files: &mut Vec<(String, PathBuf)>,
    dirs: &mut Vec<PathBuf>,
    total: &mut u64,
) -> Result<(), String> {
    if !dir {
        *total += sftp
            .metadata(from.clone())
            .await
            .map_or(0, |m| m.size.unwrap_or(0));
        files.push((from, to));
        return Ok(());
    }
    dirs.push(to.clone());
    for e in read_remote(sftp, &from).await? {
        Box::pin(walk_remote(
            sftp,
            rjoin(&from, &e.name),
            e.dir,
            to.join(&e.name),
            files,
            dirs,
            total,
        ))
        .await?;
    }
    Ok(())
}

async fn download(
    sftp: &SftpSession,
    from: &str,
    dir: bool,
    to: &Path,
    job: &Job,
) -> Result<(), String> {
    let (mut files, mut dirs, mut total) = (Vec::new(), Vec::new(), 0);
    walk_remote(
        sftp,
        from.to_string(),
        dir,
        to.to_path_buf(),
        &mut files,
        &mut dirs,
        &mut total,
    )
    .await?;
    begin(job, total)?;
    for d in dirs {
        std::fs::create_dir_all(d).map_err(es)?;
    }
    for (from, to) in files {
        let mut inp = sftp.open(from).await.map_err(es)?;
        let mut f = tokio::fs::File::create(&to).await.map_err(es)?;
        let r = async {
            copy(&mut inp, &mut f, job).await?;
            f.flush().await.map_err(es)
        }
        .await;
        if r.is_err() {
            // No half-written files left behind.
            drop(f);
            let _ = std::fs::remove_file(&to);
            return r;
        }
    }
    Ok(())
}

async fn copy<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    r: &mut R,
    w: &mut W,
    job: &Job,
) -> Result<(), String> {
    let mut buf = vec![0u8; 255 * 1024];
    loop {
        if job.cancel.load(Relaxed) {
            return Err(CANCELED.into());
        }
        let n = r.read(&mut buf).await.map_err(es)?;
        if n == 0 {
            return Ok(());
        }
        w.write_all(&buf[..n]).await.map_err(es)?;
        job.done.fetch_add(n as u64, Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_ignores_case_and_counts_chars() {
        assert_eq!(find_all("Ação ação AÇÃO", "ação"), vec![0, 5, 10]);
        assert_eq!(find_all("abc", ""), Vec::<usize>::new());
        assert_eq!(find_all("ab", "abc"), Vec::<usize>::new());
    }

    #[test]
    fn sizes_and_paths() {
        assert_eq!(human(512), "512 B");
        assert_eq!(human(1536), "1.5 KB");
        assert_eq!(human(421 * 1024 * 1024), "421 MB");
        assert_eq!(rjoin("/", "etc"), "/etc");
        assert_eq!(rjoin("/home/a", "b"), "/home/a/b");
        assert_eq!(rparent("/home/a/"), "/home");
        assert_eq!(rparent("/home"), "/");
        assert_eq!(rparent("/"), "/");
        assert_eq!(parse_mode("755"), Some(0o755));
        assert_eq!(parse_mode(" 0644 "), Some(0o644));
        assert_eq!(parse_mode("789"), None);
        assert_eq!(parse_mode(""), None);
        let mut v = vec![
            Entry {
                name: "b.txt".into(),
                dir: false,
                size: 1,
                mtime: 0,
                mode: 0,
            },
            Entry {
                name: "A".into(),
                dir: true,
                size: 0,
                mtime: 0,
                mode: 0,
            },
            Entry {
                name: "a.txt".into(),
                dir: false,
                size: 9,
                mtime: 0,
                mode: 0,
            },
        ];
        sort(&mut v, (0, true));
        assert_eq!(
            v.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
            ["A", "a.txt", "b.txt"]
        );
        sort(&mut v, (1, false));
        assert_eq!(v[1].name, "a.txt");
    }
}
