//! VNC session drawn by egui: a worker thread speaks RFB (vnc-rs) and keeps the
//! remote screen in a shared RGBA buffer; the tab uploads it as a texture and
//! sends keyboard and mouse back.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui;
use tokio::sync::mpsc;
use vnc::{ClientKeyEvent, ClientMouseEvent, PixelFormat, VncConnector, VncEncoding, VncError, VncEvent, X11Event};

use crate::i18n::{tr, trf};
use crate::theme::{self, Icon};

#[derive(Default)]
struct Screen {
    w: usize,
    h: usize,
    /// RGBA, w * h * 4 bytes.
    px: Vec<u8>,
    dirty: bool,
    live: bool,
    error: Option<String>,
    /// Text the remote side copied, for this PC's clipboard.
    clip: Option<String>,
}

pub struct VncTab {
    screen: Arc<Mutex<Screen>>,
    tx: mpsc::UnboundedSender<X11Event>,
    tex: Option<egui::TextureHandle>,
    buttons: u8,
    last: (u16, u16),
    mods: [bool; 3],
}

impl VncTab {
    /// `user` is only used by Macs (Apple Remote Desktop); plain VNC asks for the password alone.
    pub fn connect(ctx: &egui::Context, host: &str, port: u16, user: &str, password: Option<String>) -> Self {
        let screen = Arc::new(Mutex::new(Screen::default()));
        let (tx, rx) = mpsc::unbounded_channel();
        let (s, ctx, addr, user) = (screen.clone(), ctx.clone(), (host.trim().to_string(), port), user.trim().to_string());
        std::thread::spawn(move || {
            let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
                Ok(rt) => rt,
                Err(e) => return fail(&s, &ctx, e.to_string()),
            };
            if let Err(e) = rt.block_on(run(addr, user, password, rx, s.clone(), ctx.clone())) {
                fail(&s, &ctx, message(e));
            }
        });
        Self { screen, tx, tex: None, buttons: 0, last: (0, 0), mods: [false; 3] }
    }

    pub fn error(&self) -> Option<String> {
        self.screen.lock().ok()?.error.clone()
    }

    pub fn show(&mut self, ui: &mut egui::Ui, r: egui::Rect) {
        let bar = egui::Rect::from_min_max(r.min, egui::pos2(r.max.x, r.min.y + 36.0));
        ui.scope_builder(egui::UiBuilder::new().max_rect(bar.shrink2(egui::vec2(6.0, 2.0))), |ui| {
            ui.horizontal_centered(|ui| {
                if theme::secondary_button(ui, Some(Icon::Keyboard), "Ctrl+Alt+Del")
                    .on_hover_text(tr("Envia Ctrl+Alt+Del para a tela remota."))
                    .clicked()
                {
                    for (k, down) in [(0xffe3, true), (0xffe9, true), (0xffff, true), (0xffff, false), (0xffe9, false), (0xffe3, false)] {
                        self.key(k, down);
                    }
                }
            });
        });
        let r = egui::Rect::from_min_max(egui::pos2(r.min.x, bar.max.y), r.max);
        let (live, size) = {
            let Ok(mut s) = self.screen.lock() else { return };
            if let Some(t) = s.clip.take() {
                ui.ctx().copy_text(t);
            }
            if s.dirty && s.w > 0 {
                s.dirty = false;
                // shortcut: uploads the whole screen on every change; upload only changed rects if it gets slow.
                let img = egui::ColorImage::from_rgba_unmultiplied([s.w, s.h], &s.px);
                match &mut self.tex {
                    Some(t) => t.set(img, egui::TextureOptions::LINEAR),
                    None => self.tex = Some(ui.ctx().load_texture("vnc", img, egui::TextureOptions::LINEAR)),
                }
            }
            (s.live, egui::vec2(s.w as f32, s.h as f32))
        };
        let resp = ui.allocate_rect(r, egui::Sense::click_and_drag());
        ui.painter().rect_filled(r, 0.0, egui::Color32::BLACK);
        let (Some(tex), true) = (&self.tex, live) else {
            ui.put(r, egui::Spinner::new().size(24.0));
            return;
        };
        let scale = (r.width() / size.x).min(r.height() / size.y);
        let img = egui::Rect::from_center_size(r.center(), size * scale);
        ui.painter().image(tex.id(), img, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), egui::Color32::WHITE);

        if resp.clicked() || resp.drag_started() {
            resp.request_focus();
        }
        // Tab, arrows and Esc belong to the remote screen, not to egui focus moves.
        ui.memory_mut(|m| {
            m.set_focus_lock_filter(
                resp.id,
                egui::EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape: true },
            )
        });
        let focused = resp.has_focus();
        let events = ui.input(|i| i.events.clone());
        for ev in events {
            match ev {
                egui::Event::PointerMoved(p) if img.contains(p) || self.buttons != 0 => self.pointer(p, img, scale, self.buttons),
                egui::Event::PointerButton { pos, button, pressed, .. } if img.contains(pos) || self.buttons != 0 => {
                    let bit = match button {
                        egui::PointerButton::Primary => 1,
                        egui::PointerButton::Middle => 2,
                        egui::PointerButton::Secondary => 4,
                        _ => continue,
                    };
                    let b = if pressed { self.buttons | bit } else { self.buttons & !bit };
                    self.pointer(pos, img, scale, b);
                }
                egui::Event::MouseWheel { delta, .. } if resp.hovered() => {
                    let bit = if delta.y > 0.0 { 8 } else if delta.y < 0.0 { 16 } else { continue };
                    self.mouse(self.last, self.buttons | bit);
                    self.mouse(self.last, self.buttons);
                }
                // Ctrl+V: hand the text to the remote clipboard, then paste it there.
                egui::Event::Paste(t) if focused => {
                    let _ = self.tx.send(X11Event::CopyText(t));
                    self.tap('v' as u32);
                }
                egui::Event::Text(t) if focused => {
                    for ch in t.chars() {
                        self.tap(char_keysym(ch));
                    }
                }
                egui::Event::Key { key, pressed, modifiers, .. } if focused => {
                    self.modifiers(modifiers);
                    if let Some(k) = key_keysym(key) {
                        self.key(k, pressed);
                    } else if modifiers.ctrl || modifiers.alt {
                        // With Ctrl/Alt held egui sends no Text, so the letter comes from the key.
                        let name = key.name();
                        if name.len() == 1 {
                            self.key(name.to_ascii_lowercase().as_bytes()[0] as u32, pressed);
                        }
                    }
                }
                // egui turns Ctrl+C / Ctrl+X into these: send the keys themselves (Ctrl is already down).
                egui::Event::Copy if focused => self.tap('c' as u32),
                egui::Event::Cut if focused => self.tap('x' as u32),
                egui::Event::WindowFocused(false) => self.modifiers(egui::Modifiers::NONE),
                _ => {}
            }
        }
    }

    fn key(&self, keycode: u32, down: bool) {
        let _ = self.tx.send(X11Event::KeyEvent(ClientKeyEvent { keycode, down }));
    }

    fn tap(&self, k: u32) {
        self.key(k, true);
        self.key(k, false);
    }

    fn modifiers(&mut self, m: egui::Modifiers) {
        for (i, (on, sym)) in [(m.shift, 0xffe1), (m.ctrl, 0xffe3), (m.alt, 0xffe9)].into_iter().enumerate() {
            if on != self.mods[i] {
                self.mods[i] = on;
                self.key(sym, on);
            }
        }
    }

    fn pointer(&mut self, p: egui::Pos2, img: egui::Rect, scale: f32, buttons: u8) {
        let v = ((p - img.min) / scale).max(egui::Vec2::ZERO);
        self.buttons = buttons;
        self.mouse((v.x as u16, v.y as u16), buttons);
    }

    fn mouse(&mut self, at: (u16, u16), bottons: u8) {
        self.last = at;
        let _ = self.tx.send(X11Event::PointerEvent(ClientMouseEvent { position_x: at.0, position_y: at.1, bottons }));
    }
}

fn fail(s: &Mutex<Screen>, ctx: &egui::Context, msg: String) {
    if let Ok(mut s) = s.lock() {
        s.error.get_or_insert(msg);
    }
    ctx.request_repaint();
}

fn message(e: VncError) -> String {
    match e {
        VncError::NoPassword => tr("O servidor VNC pede senha: salve a senha na conexão.").into(),
        VncError::WrongPassword => tr("Senha VNC incorreta.").into(),
        VncError::ClientNotRunning => tr("A conexão remota foi fechada.").into(),
        e => trf("Erro VNC: {}", e),
    }
}

async fn run(
    addr: (String, u16),
    user: String,
    password: Option<String>,
    mut rx: mpsc::UnboundedReceiver<X11Event>,
    s: Arc<Mutex<Screen>>,
    ctx: egui::Context,
) -> Result<(), VncError> {
    let tcp = tokio::time::timeout(Duration::from_secs(10), tokio::net::TcpStream::connect(addr))
        .await
        .map_err(|_| VncError::IoError(std::io::ErrorKind::TimedOut.into()))??;
    let pw = password.clone();
    let mut c = VncConnector::new(tcp).set_auth_method(async move { pw.ok_or(VncError::NoPassword) });
    if let (false, Some(p)) = (user.is_empty(), password) {
        c = c.set_ard_credentials(user, p);
    }
    // No JPEG quality and no cursor pseudo-encoding: the server draws the pointer into the picture.
    let vnc = c
        .add_encoding(VncEncoding::Tight)
        .add_encoding(VncEncoding::Zrle)
        .add_encoding(VncEncoding::CopyRect)
        .add_encoding(VncEncoding::Raw)
        .add_encoding(VncEncoding::DesktopSizePseudo)
        .allow_shared(true)
        .set_pixel_format(PixelFormat::rgba())
        .build()?
        .try_start()
        .await?
        .finish()?;
    vnc.input(X11Event::FullRefresh).await?;
    let mut tick = Instant::now();
    loop {
        let mut busy = false;
        while let Some(e) = vnc.poll_event().await? {
            busy = true;
            let Ok(mut sc) = s.lock() else { return Ok(()) };
            apply(&mut sc, e);
        }
        loop {
            match rx.try_recv() {
                Ok(e) => {
                    busy = true;
                    vnc.input(e).await?
                }
                // Tab closed: stop.
                Err(mpsc::error::TryRecvError::Disconnected) => {
                    let _ = vnc.close().await;
                    return Ok(());
                }
                Err(mpsc::error::TryRecvError::Empty) => break,
            }
        }
        if busy {
            ctx.request_repaint();
        }
        if tick.elapsed() >= Duration::from_millis(33) {
            tick = Instant::now();
            vnc.input(X11Event::Refresh).await?;
        }
        if !busy {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
}

fn apply(s: &mut Screen, e: VncEvent) {
    match e {
        VncEvent::SetResolution(r) => {
            (s.w, s.h) = (r.width as usize, r.height as usize);
            s.px = vec![0; s.w * s.h * 4];
            s.live = true;
        }
        VncEvent::RawImage(r, data) => {
            let (x, y, w, h) = (r.x as usize, r.y as usize, r.width as usize, r.height as usize);
            if x >= s.w {
                return;
            }
            let n = w.min(s.w - x);
            for row in 0..h.min(s.h.saturating_sub(y)) {
                let Some(src) = data.get(row * w * 4..(row * w + n) * 4) else { break };
                let d = ((y + row) * s.w + x) * 4;
                s.px[d..d + n * 4].copy_from_slice(src);
                // The alpha byte is padding on the wire.
                for a in s.px[d + 3..d + n * 4].iter_mut().step_by(4) {
                    *a = 255;
                }
            }
        }
        VncEvent::Copy(dst, src) => {
            let (w, h) = (src.width as usize, src.height as usize);
            let fits = |x: u16, y: u16| x as usize + w <= s.w && y as usize + h <= s.h;
            if !fits(src.x, src.y) || !fits(dst.x, dst.y) {
                return;
            }
            let mut tmp = Vec::with_capacity(w * h * 4);
            for row in 0..h {
                let i = ((src.y as usize + row) * s.w + src.x as usize) * 4;
                tmp.extend_from_slice(&s.px[i..i + w * 4]);
            }
            for row in 0..h {
                let i = ((dst.y as usize + row) * s.w + dst.x as usize) * 4;
                s.px[i..i + w * 4].copy_from_slice(&tmp[row * w * 4..(row + 1) * w * 4]);
            }
        }
        VncEvent::Text(t) => {
            s.clip = Some(t);
            return;
        }
        VncEvent::Error(m) => {
            s.error.get_or_insert(trf("Erro VNC: {}", m));
        }
        _ => return,
    }
    s.dirty = true;
}

/// X11 keysym of a typed character: Latin-1 as is, the rest as Unicode keysyms.
fn char_keysym(ch: char) -> u32 {
    match ch as u32 {
        c @ (0x20..=0x7e | 0xa0..=0xff) => c,
        c => 0x0100_0000 + c,
    }
}

fn key_keysym(k: egui::Key) -> Option<u32> {
    use egui::Key::*;
    Some(match k {
        Enter => 0xff0d,
        Backspace => 0xff08,
        Tab => 0xff09,
        Escape => 0xff1b,
        Delete => 0xffff,
        Insert => 0xff63,
        Home => 0xff50,
        End => 0xff57,
        PageUp => 0xff55,
        PageDown => 0xff56,
        ArrowLeft => 0xff51,
        ArrowUp => 0xff52,
        ArrowRight => 0xff53,
        ArrowDown => 0xff54,
        F1 => 0xffbe,
        F2 => 0xffbf,
        F3 => 0xffc0,
        F4 => 0xffc1,
        F5 => 0xffc2,
        F6 => 0xffc3,
        F7 => 0xffc4,
        F8 => 0xffc5,
        F9 => 0xffc6,
        F10 => 0xffc7,
        F11 => 0xffc8,
        F12 => 0xffc9,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keysyms_and_screen_updates() {
        assert_eq!(char_keysym('a'), 0x61);
        assert_eq!(char_keysym('ç'), 0xe7);
        assert_eq!(char_keysym('€'), 0x0100_20ac);
        let mut s = Screen::default();
        apply(&mut s, VncEvent::SetResolution((4, 2).into()));
        let r = |x, y, width, height| vnc::Rect { x, y, width, height };
        apply(&mut s, VncEvent::RawImage(r(0, 0, 1, 1), vec![9, 8, 7, 0]));
        assert_eq!(&s.px[0..4], &[9, 8, 7, 255]);
        apply(&mut s, VncEvent::Copy(r(3, 1, 1, 1), r(0, 0, 1, 1)));
        assert_eq!(&s.px[28..32], &[9, 8, 7, 255]);
        // Past the edge: clipped, never a panic.
        apply(&mut s, VncEvent::RawImage(r(3, 1, 5, 5), vec![1; 100]));
        apply(&mut s, VncEvent::Copy(r(3, 1, 2, 2), r(0, 0, 2, 2)));
        assert_eq!(&s.px[28..32], &[1, 1, 1, 255]);
    }
}
