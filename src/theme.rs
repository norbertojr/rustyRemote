//! Design tokens, fonts and the few custom widgets. Every colour and font in the UI comes from here.
use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId,
    FontSelection, Margin, Rect, Response, Sense, Stroke, StrokeKind, TextStyle, TextWrapMode, Ui,
    Vec2, WidgetText, pos2, vec2,
};
pub use lucide_icons::Icon;
use std::sync::atomic::{AtomicBool, Ordering};
use std::{path::PathBuf, sync::Arc};

const fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

/// One theme's colours. Every colour in the UI comes from the active palette (`c()`).
pub struct Palette {
    pub dark: bool,
    // Surfaces, darkest to lightest (dark theme).
    pub input: Color32,
    pub base: Color32,
    pub panel: Color32,
    pub row_hover: Color32,
    pub card: Color32,
    pub row_selected: Color32,
    pub card_hover: Color32,
    pub border: Color32,
    pub border_strong: Color32,
    pub text: Color32,
    pub text_muted: Color32,
    // The one signal colour: primary action, selection, state.
    pub accent: Color32,
    pub accent_hover: Color32,
    pub accent_pressed: Color32,
    pub on_accent: Color32,
    pub danger: Color32,
    /// Online dot on Home cards.
    pub success: Color32,
}

/// Dracula (spec.draculatheme.com): background #282A36, selection #44475A, foreground #F8F8F2,
/// purple #BD93F9, red #FF5555, ANSI black #21222C. Other shades step between those.
pub const DRACULA: Palette = Palette {
    dark: true,
    input: rgb(0x21222C),
    base: rgb(0x1E1F29),
    panel: rgb(0x282A36),
    row_hover: rgb(0x2F3140),
    card: rgb(0x343746),
    row_selected: rgb(0x44475A),
    card_hover: rgb(0x3C3F51),
    border: rgb(0x393B4C),
    border_strong: rgb(0x4D5066),
    text: rgb(0xF8F8F2),
    // Dracula comment (#6272A4) is under 4.5:1 on the background; this lighter tint keeps its hue.
    text_muted: rgb(0xA3ABCC),
    accent: rgb(0xBD93F9),
    accent_hover: rgb(0xCDABFB),
    accent_pressed: rgb(0xA97CF0),
    on_accent: rgb(0x282A36),
    danger: rgb(0xFF5555),
    success: rgb(0x50FA7B),
};

/// Light theme: neutral surfaces with a darker Dracula purple so text and accent stay above 4.5:1.
pub const LIGHT: Palette = Palette {
    dark: false,
    input: rgb(0xFFFFFF),
    base: rgb(0xEEEEF4),
    panel: rgb(0xFAFAFC),
    row_hover: rgb(0xE4E4EE),
    card: rgb(0xFFFFFF),
    row_selected: rgb(0xDCDAF0),
    card_hover: rgb(0xF3F2FA),
    border: rgb(0xDADAE5),
    border_strong: rgb(0xC2C1D3),
    text: rgb(0x1F1F2B),
    text_muted: rgb(0x5B5E73),
    accent: rgb(0x6F4FD8),
    accent_hover: rgb(0x7E62DF),
    accent_pressed: rgb(0x5E40C4),
    on_accent: rgb(0xFFFFFF),
    danger: rgb(0xC62828),
    success: rgb(0x1E8E4E),
};

static LIGHT_ON: AtomicBool = AtomicBool::new(false);

/// The active palette.
pub fn c() -> &'static Palette {
    if LIGHT_ON.load(Ordering::Relaxed) {
        &LIGHT
    } else {
        &DRACULA
    }
}

pub const RADIUS: u8 = 6; // rows, controls
pub const RADIUS_LG: u8 = 8; // cards, panels
pub const CONTROL_H: f32 = 34.0;

// Type scale, ratio ~1.15.
pub const SIZE_SMALL: f32 = 12.5;
pub const SIZE_BODY: f32 = 14.0;
pub const SIZE_TITLE: f32 = 16.0;
pub const SIZE_ICON: f32 = 16.0;

fn family(name: &str) -> FontFamily {
    FontFamily::Name(name.into())
}

pub fn icons(size: f32) -> FontId {
    FontId::new(size, family("icons"))
}

pub fn semibold(size: f32) -> FontId {
    FontId::new(size, family("semibold"))
}

pub fn body(size: f32) -> FontId {
    FontId::proportional(size)
}

/// "icon  text" for places that take a plain string (tabs, buttons): Lucide is a fallback of the body face.
pub fn with_icon(icon: Icon, text: &str) -> String {
    format!("{}  {text}", icon.unicode())
}

pub fn install(ctx: &egui::Context, light: bool) {
    let mut f = FontDefinitions::default();
    let fonts = std::env::var_os("WINDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| "C:\\Windows".into())
        .join("Fonts");
    let mut load = |key: &str, file: &str| -> bool {
        std::fs::read(fonts.join(file))
            .map(|b| {
                f.font_data
                    .insert(key.into(), Arc::new(FontData::from_owned(b)))
            })
            .is_ok()
    };
    let has_regular = load("segoe", "segoeui.ttf");
    let has_semibold = load("segoe-sb", "seguisb.ttf");
    f.font_data.insert(
        "lucide".into(),
        Arc::new(FontData::from_static(lucide_icons::LUCIDE_FONT_BYTES)),
    );

    let prop = f.families.get_mut(&FontFamily::Proportional).unwrap();
    if has_regular {
        prop.insert(0, "segoe".into());
    }
    prop.push("lucide".into());
    let mut sb = prop.clone();
    if has_semibold {
        sb.insert(0, "segoe-sb".into());
    }
    f.families.insert(family("semibold"), sb);
    f.families.insert(family("icons"), vec!["lucide".into()]);
    ctx.set_fonts(f);
    set_light(ctx, light);
}

/// Switches palette and re-applies the egui style.
pub fn set_light(ctx: &egui::Context, light: bool) {
    LIGHT_ON.store(light, Ordering::Relaxed);
    let theme = if light {
        egui::Theme::Light
    } else {
        egui::Theme::Dark
    };
    ctx.set_theme(theme);
    ctx.style_mut_of(theme, |s| {
        s.text_styles = [
            (TextStyle::Small, body(SIZE_SMALL)),
            (TextStyle::Body, body(SIZE_BODY)),
            (TextStyle::Button, body(SIZE_BODY)),
            (TextStyle::Heading, semibold(SIZE_TITLE)),
            (TextStyle::Monospace, FontId::monospace(13.0)),
        ]
        .into();
        s.spacing.item_spacing = vec2(8.0, 6.0);
        s.spacing.button_padding = vec2(12.0, 6.0);
        s.spacing.interact_size.y = CONTROL_H - 4.0;
        s.spacing.menu_margin = Margin::same(6);

        let v = &mut s.visuals;
        v.dark_mode = c().dark;
        v.panel_fill = c().base;
        v.window_fill = c().panel;
        v.extreme_bg_color = c().input;
        v.faint_bg_color = c().row_hover;
        v.code_bg_color = c().card;
        v.hyperlink_color = c().accent;
        v.weak_text_color = Some(c().text_muted);
        v.window_stroke = Stroke::new(1.0, c().border);
        v.window_corner_radius = CornerRadius::same(RADIUS_LG);
        v.menu_corner_radius = CornerRadius::same(RADIUS_LG);
        v.selection.bg_fill = c().accent.gamma_multiply(0.30);
        v.selection.stroke = Stroke::new(1.5, c().accent);
        v.text_cursor.stroke = Stroke::new(2.0, c().accent);
        let w = &mut v.widgets;
        for (st, fill, stroke, text) in [
            (&mut w.noninteractive, c().panel, c().border, c().text),
            (&mut w.inactive, c().card, c().border, c().text),
            (&mut w.hovered, c().card_hover, c().border_strong, c().text),
            (&mut w.active, c().row_selected, c().accent, c().text),
            (&mut w.open, c().card_hover, c().border_strong, c().text),
        ] {
            st.bg_fill = fill;
            st.weak_bg_fill = fill;
            st.bg_stroke = Stroke::new(1.0, stroke);
            st.fg_stroke = Stroke::new(1.5, text);
            st.corner_radius = CornerRadius::same(RADIUS);
            st.expansion = 0.0;
        }
    });
}

fn galley(ui: &Ui, text: &str, font: FontId, max_w: f32) -> Arc<egui::Galley> {
    WidgetText::from(text).into_galley(
        ui,
        Some(TextWrapMode::Truncate),
        max_w,
        FontSelection::FontId(font),
    )
}

fn focus_ring(ui: &Ui, resp: &Response, rect: Rect, radius: u8) {
    if resp.has_focus() {
        ui.painter().rect_stroke(
            rect,
            radius,
            Stroke::new(1.5, c().accent),
            StrokeKind::Inside,
        );
    }
}

/// Sidebar row: icon + label, hover fill, selected fill with the accent pill.
pub fn nav_row(ui: &mut Ui, icon: Icon, label: &str, indent: f32, selected: bool) -> Response {
    let (rect, resp) = ui.allocate_exact_size(
        vec2(ui.available_width(), CONTROL_H),
        Sense::click_and_drag(),
    );
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        let bg = if selected || resp.is_pointer_button_down_on() {
            c().row_selected
        } else if resp.hovered() {
            c().row_hover
        } else {
            Color32::TRANSPARENT
        };
        p.rect_filled(rect, RADIUS, bg);
        if selected {
            let pill =
                Rect::from_center_size(pos2(rect.left() + 1.5, rect.center().y), vec2(3.0, 16.0));
            p.rect_filled(pill, 2, c().accent);
        }
        let x = rect.left() + 12.0 + indent;
        let cy = rect.center().y;
        p.text(
            pos2(x + 8.0, cy),
            Align2::CENTER_CENTER,
            icon.unicode(),
            icons(SIZE_ICON),
            c().accent,
        );
        // Room on the right for the row's status / count, "i" and pencil.
        let g = galley(ui, label, body(SIZE_BODY), rect.right() - x - 100.0);
        p.galley(pos2(x + 28.0, cy - g.size().y / 2.0), g, c().text);
        focus_ring(ui, &resp, rect, RADIUS);
    }
    resp
}

/// Small icon button at the right end of a row, shown while the row is hovered or `always`.
/// Added after the row, so it wins the click over the row underneath.
pub fn row_action(
    ui: &mut Ui,
    row: Rect,
    inset: f32,
    id: egui::Id,
    icon: Icon,
    label: &str,
    always: bool,
) -> bool {
    if !always && !ui.rect_contains_pointer(row) {
        return false;
    }
    let r = Rect::from_center_size(
        pos2(row.right() - inset - 13.0, row.center().y),
        vec2(26.0, 26.0),
    );
    let resp = ui.interact(r, id, Sense::click());
    let p = ui.painter();
    if resp.hovered() {
        p.rect_filled(r, RADIUS, c().card_hover);
    }
    let color = if resp.hovered() {
        c().text
    } else {
        c().text_muted
    };
    p.text(
        r.center(),
        Align2::CENTER_CENTER,
        icon.unicode(),
        icons(14.0),
        color,
    );
    focus_ring(ui, &resp, r, RADIUS);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    resp.on_hover_text(label).clicked()
}

/// Muted "i" at the right end of a row whose tooltip is `text` (e.g. a connection's description).
pub fn row_info(ui: &mut Ui, row: Rect, inset: f32, id: egui::Id, text: &str) {
    let r = Rect::from_center_size(
        pos2(row.right() - inset - 13.0, row.center().y),
        vec2(26.0, 26.0),
    );
    let resp = ui.interact(r, id, Sense::hover());
    let color = if resp.hovered() {
        c().text
    } else {
        c().text_muted
    };
    ui.painter().text(
        r.center(),
        Align2::CENTER_CENTER,
        Icon::Info.unicode(),
        icons(14.0),
        color,
    );
    resp.on_hover_text(text);
}

/// Side-rail tab (collapsed sidebar): icon on top, label running downward.
pub fn rail_button(ui: &mut Ui, icon: Icon, label: &str, active: bool) -> Response {
    let g = galley(ui, label, body(SIZE_BODY), f32::INFINITY);
    let (rect, resp) = ui.allocate_exact_size(
        vec2(ui.available_width(), g.size().x + 44.0),
        Sense::click(),
    );
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        let fill = if active {
            c().row_selected
        } else if resp.hovered() {
            c().row_hover
        } else {
            Color32::TRANSPARENT
        };
        p.rect_filled(rect, RADIUS, fill);
        let color = if active || resp.hovered() {
            c().text
        } else {
            c().text_muted
        };
        p.text(
            pos2(rect.center().x, rect.top() + 16.0),
            Align2::CENTER_CENTER,
            icon.unicode(),
            icons(SIZE_ICON),
            c().accent,
        );
        // Rotated a quarter turn clockwise around its top-left, so it reads top to bottom.
        let pos = pos2(rect.center().x + g.size().y / 2.0, rect.top() + 32.0);
        p.add(egui::epaint::TextShape::new(pos, g, color).with_angle(std::f32::consts::FRAC_PI_2));
        focus_ring(ui, &resp, rect, RADIUS);
    }
    resp
}

/// Sidebar group heading (a top-level folder). Click toggles; the chevron shows the state.
pub fn section_label(ui: &mut Ui, text: &str, open: bool) -> Response {
    ui.add_space(6.0);
    let (rect, resp) =
        ui.allocate_exact_size(vec2(ui.available_width(), 26.0), Sense::click_and_drag());
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        let color = if resp.hovered() {
            c().text
        } else {
            c().text_muted
        };
        let g = galley(ui, text, body(SIZE_SMALL), rect.width() - 40.0);
        p.galley(
            pos2(rect.left() + 12.0, rect.center().y - g.size().y / 2.0),
            g,
            color,
        );
        let chevron = if open {
            Icon::ChevronDown
        } else {
            Icon::ChevronRight
        };
        p.text(
            pos2(rect.right() - 14.0, rect.center().y),
            Align2::CENTER_CENTER,
            chevron.unicode(),
            icons(14.0),
            color,
        );
        focus_ring(ui, &resp, rect, RADIUS);
    }
    resp
}

/// Home tab tile: icon, name (with " / folder" muted after it when given), host.
pub fn card(
    ui: &mut Ui,
    size: Vec2,
    icon: Icon,
    title: &str,
    folder: Option<&str>,
    subtitle: &str,
) -> Response {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        let fill = if resp.is_pointer_button_down_on() {
            c().row_selected
        } else if resp.hovered() {
            c().card_hover
        } else {
            c().card
        };
        let stroke = if resp.hovered() {
            c().border_strong
        } else {
            c().border
        };
        p.rect(
            rect,
            RADIUS_LG,
            fill,
            Stroke::new(1.0, stroke),
            StrokeKind::Inside,
        );
        let pad = 16.0;
        p.text(
            pos2(rect.left() + pad, rect.top() + 28.0),
            Align2::LEFT_CENTER,
            icon.unicode(),
            icons(24.0),
            c().accent,
        );
        let max_w = rect.width() - 2.0 * pad;
        let t = galley(ui, title, body(SIZE_BODY), max_w);
        let title_w = t.size().x;
        p.galley(pos2(rect.left() + pad, rect.top() + 52.0), t, c().text);
        let room = max_w - title_w;
        if let Some(f) = folder.filter(|_| room > 30.0) {
            let g = galley(ui, &format!(" / {f}"), body(SIZE_BODY), room);
            p.galley(
                pos2(rect.left() + pad + title_w, rect.top() + 52.0),
                g,
                c().text_muted,
            );
        }
        let s = galley(ui, subtitle, body(SIZE_SMALL), max_w);
        p.galley(
            pos2(rect.left() + pad, rect.top() + 72.0),
            s,
            c().text_muted,
        );
        focus_ring(ui, &resp, rect, RADIUS_LG);
    }
    resp
}

fn button(ui: &mut Ui, icon: Option<Icon>, text: &str, primary: bool, min_w: f32) -> Response {
    let font = body(SIZE_BODY);
    let g = galley(ui, text, font, f32::INFINITY);
    let icon_w = if icon.is_some() { 24.0 } else { 0.0 };
    let content_w = g.size().x + icon_w;
    let size = vec2((content_w + 28.0).max(min_w), CONTROL_H);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    if ui.is_rect_visible(rect) {
        let down = resp.is_pointer_button_down_on();
        let (fill, fg, stroke) = match (primary, down, resp.hovered()) {
            (true, true, _) => (c().accent_pressed, c().on_accent, Color32::TRANSPARENT),
            (true, _, true) => (c().accent_hover, c().on_accent, Color32::TRANSPARENT),
            (true, _, _) => (c().accent, c().on_accent, Color32::TRANSPARENT),
            (false, true, _) => (c().row_selected, c().text, c().border_strong),
            (false, _, true) => (c().card_hover, c().text, c().border_strong),
            (false, _, _) => (c().card, c().text, c().border),
        };
        let p = ui.painter();
        p.rect(
            rect,
            RADIUS,
            fill,
            Stroke::new(1.0, stroke),
            StrokeKind::Inside,
        );
        let mut x = rect.center().x - content_w / 2.0;
        if let Some(i) = icon {
            p.text(
                pos2(x + 8.0, rect.center().y),
                Align2::CENTER_CENTER,
                i.unicode(),
                icons(SIZE_ICON),
                fg,
            );
            x += icon_w;
        }
        p.galley(pos2(x, rect.center().y - g.size().y / 2.0), g, fg);
        if resp.has_focus() {
            p.rect_stroke(
                rect.expand(2.0),
                RADIUS + 2,
                Stroke::new(1.5, c().accent),
                StrokeKind::Outside,
            );
        }
    }
    resp
}

pub fn primary_button(ui: &mut Ui, icon: Option<Icon>, text: &str) -> Response {
    button(ui, icon, text, true, 0.0)
}

/// Primary button stretched to `width`, content centred.
pub fn primary_button_w(ui: &mut Ui, icon: Option<Icon>, text: &str, width: f32) -> Response {
    button(ui, icon, text, true, width)
}

pub fn secondary_button_w(ui: &mut Ui, icon: Option<Icon>, text: &str, width: f32) -> Response {
    button(ui, icon, text, false, width)
}

pub fn secondary_button(ui: &mut Ui, icon: Option<Icon>, text: &str) -> Response {
    button(ui, icon, text, false, 0.0)
}

/// Square icon-only button with a tooltip (the tooltip doubles as its accessible name).
pub fn icon_button(ui: &mut Ui, icon: Icon, label: &str) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(CONTROL_H, CONTROL_H), Sense::click());
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        if resp.hovered() || resp.is_pointer_button_down_on() {
            p.rect_filled(rect, RADIUS, c().row_selected);
        }
        let color = if resp.hovered() {
            c().text
        } else {
            c().text_muted
        };
        p.text(
            rect.center(),
            Align2::CENTER_CENTER,
            icon.unicode(),
            icons(SIZE_ICON),
            color,
        );
        focus_ring(ui, &resp, rect, RADIUS);
    }
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    resp.on_hover_text(label)
}

/// Two-or-more option switch; returns the index clicked this frame.
pub fn segmented(ui: &mut Ui, options: &[&str], selected: usize) -> Option<usize> {
    let mut clicked = None;
    let w = ui.available_width();
    let (outer, _) = ui.allocate_exact_size(vec2(w, CONTROL_H), Sense::hover());
    // Recessed track, raised selected segment: readable in both themes.
    ui.painter().rect(
        outer,
        RADIUS,
        c().base,
        Stroke::new(1.0, c().border),
        StrokeKind::Inside,
    );
    let seg_w = (w - 4.0) / options.len() as f32;
    for (i, label) in options.iter().enumerate() {
        let r = Rect::from_min_size(
            pos2(outer.left() + 2.0 + seg_w * i as f32, outer.top() + 2.0),
            vec2(seg_w, CONTROL_H - 4.0),
        );
        let resp = ui.interact(r, ui.scope_id().with(("seg", options, i)), Sense::click());
        let on = i == selected;
        if on {
            ui.painter().rect(
                r,
                RADIUS - 1,
                c().card,
                Stroke::new(1.0, c().border_strong),
                StrokeKind::Inside,
            );
        } else if resp.hovered() {
            ui.painter().rect_filled(r, RADIUS - 1, c().row_hover);
        }
        let color = if on { c().text } else { c().text_muted };
        ui.painter().text(
            r.center(),
            Align2::CENTER_CENTER,
            *label,
            if on {
                semibold(SIZE_BODY)
            } else {
                body(SIZE_BODY)
            },
            color,
        );
        focus_ring(ui, &resp, r, RADIUS - 1);
        if resp.clicked() {
            clicked = Some(i);
        }
    }
    clicked
}

/// Compact on/off row: label, an "i" whose tooltip holds `hint`, and the switch at the end.
/// The whole row is the hit target; Space/Enter toggle it when focused. Returns true when flipped.
pub fn toggle(ui: &mut Ui, label: &str, hint: &str, on: &mut bool) -> bool {
    let w = ui.available_width();
    let title = galley(ui, label, body(SIZE_BODY), w - 80.0);
    let (rect, resp) = ui.allocate_exact_size(vec2(w, CONTROL_H - 2.0), Sense::click());
    if resp.clicked() {
        *on = !*on;
    }
    let t = ui.ctx().animate_bool_responsive(resp.id, *on);
    // Info icon right after the label; hover-only, so a click still reaches the row.
    let info = Rect::from_center_size(
        pos2(rect.left() + 8.0 + title.size().x + 14.0, rect.center().y),
        vec2(20.0, 20.0),
    );
    let info_resp = ui.interact(info, resp.id.with("info"), Sense::hover());
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        if resp.hovered() || info_resp.hovered() {
            p.rect_filled(rect, RADIUS, c().row_hover);
        }
        p.galley(
            pos2(rect.left() + 8.0, rect.center().y - title.size().y / 2.0),
            title,
            c().text,
        );
        let info_color = if info_resp.hovered() {
            c().text
        } else {
            c().text_muted
        };
        p.text(
            info.center(),
            Align2::CENTER_CENTER,
            Icon::Info.unicode(),
            icons(14.0),
            info_color,
        );
        // Switch: track fills with the accent, the knob slides right.
        let track =
            Rect::from_center_size(pos2(rect.right() - 28.0, rect.center().y), vec2(38.0, 22.0));
        let fill = c().border_strong.lerp_to_gamma(c().accent, t);
        p.rect_filled(track, 11, fill);
        let knob_x = egui::lerp((track.left() + 11.0)..=(track.right() - 11.0), t);
        let knob = c().text_muted.lerp_to_gamma(c().on_accent, t);
        p.circle_filled(pos2(knob_x, track.center().y), 8.0, knob);
        focus_ring(ui, &resp, rect, RADIUS);
    }
    info_resp.on_hover_text(hint);
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, *on, label));
    resp.clicked()
}

/// Form group heading with a hairline above it, so groups read as blocks.
pub fn group_title(ui: &mut Ui, text: &str) {
    ui.add_space(10.0);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(rect, 0, c().border);
    ui.add_space(12.0);
    ui.label(
        egui::RichText::new(text)
            .font(semibold(SIZE_BODY))
            .color(c().text),
    );
    ui.add_space(6.0);
}

/// Form field: small muted label above the control, full width.
pub fn field<R>(ui: &mut Ui, label: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.label(
        egui::RichText::new(label)
            .font(body(SIZE_SMALL))
            .color(c().text_muted),
    );
    let r = add(ui);
    ui.add_space(8.0);
    r
}

pub fn text_input<'a>(text: &'a mut String) -> egui::TextEdit<'a> {
    egui::TextEdit::singleline(text)
        .desired_width(f32::INFINITY)
        .margin(vec2(10.0, 8.0))
        .background_color(c().input)
}

/// Centered empty / error / loading message with an optional action.
pub fn state_message(
    ui: &mut Ui,
    icon: Icon,
    title: &str,
    body_text: &str,
    action: Option<&str>,
) -> bool {
    let mut clicked = false;
    ui.vertical_centered(|ui| {
        ui.add_space((ui.available_height() / 2.0 - 90.0).max(24.0));
        ui.label(
            egui::RichText::new(icon.unicode().to_string())
                .font(icons(36.0))
                .color(c().text_muted),
        );
        ui.add_space(10.0);
        ui.label(
            egui::RichText::new(title)
                .font(semibold(SIZE_TITLE))
                .color(c().text),
        );
        ui.label(egui::RichText::new(body_text).color(c().text_muted));
        if let Some(a) = action {
            ui.add_space(14.0);
            clicked = primary_button(ui, None, a).clicked();
        }
    });
    clicked
}
