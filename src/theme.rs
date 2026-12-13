//! 「晨雾」主题：配色、字体、矢量图标、按钮和卡片等小部件。

use eframe::egui::{self, Color32, CornerRadius, FontFamily, FontId, Pos2, Rect, Response, Sense, Stroke, Ui, pos2, vec2};

pub const BG: Color32 = Color32::from_rgb(0xF6, 0xF8, 0xFB);
pub const CARD: Color32 = Color32::WHITE;
pub const BORDER: Color32 = Color32::from_rgb(0xE1, 0xE7, 0xEF);
pub const LINE: Color32 = Color32::from_rgb(0xED, 0xF1, 0xF6);
pub const INK: Color32 = Color32::from_rgb(0x1F, 0x2A, 0x37);
pub const INK2: Color32 = Color32::from_rgb(0x33, 0x41, 0x55);
pub const MUTED: Color32 = Color32::from_rgb(0x5A, 0x66, 0x76);
pub const FAINT: Color32 = Color32::from_rgb(0x94, 0xA0, 0xB0);
pub const LINENO: Color32 = Color32::from_rgb(0xA5, 0xAF, 0xBD);
pub const HOVER: Color32 = Color32::from_rgb(0xF1, 0xF4, 0xF8);
pub const HATCH: Color32 = Color32::from_rgb(0xEC, 0xF0, 0xF5);

pub const ACCENT: Color32 = Color32::from_rgb(0x5B, 0x6C, 0xF0);
pub const ACCENT_SOFT: Color32 = Color32::from_rgb(0xEE, 0xF0, 0xFE);
pub const TEAL_LOGO: Color32 = Color32::from_rgb(0x2E, 0xC4, 0xA6);

pub const CHG: Color32 = Color32::from_rgb(0xFF, 0xF4, 0xDB);
pub const CHG_S: Color32 = Color32::from_rgb(0xFF, 0xD9, 0x8A);
/// 修改行里具体变了的词：只把字改成红色。
pub const WORD_FG: Color32 = Color32::from_rgb(0xD9, 0x1E, 0x1E);
pub const DEL: Color32 = Color32::from_rgb(0xFF, 0xE8, 0xE6);
pub const DEL_S: Color32 = Color32::from_rgb(0xF7, 0xA9, 0xA2);
pub const INS: Color32 = Color32::from_rgb(0xE2, 0xF6, 0xEA);
pub const INS_S: Color32 = Color32::from_rgb(0x8E, 0xD9, 0xAA);

pub const DIFF_FG: Color32 = Color32::from_rgb(0xC2, 0x41, 0x0C);
pub const FOLDER: Color32 = Color32::from_rgb(0xE3, 0xA8, 0x2B);

pub fn bold() -> FontFamily {
    FontFamily::Name("bold".into())
}
pub fn ui_font(size: f32) -> FontId {
    FontId::proportional(size)
}
pub fn bold_font(size: f32) -> FontId {
    FontId::new(size, bold())
}
pub fn mono_font(size: f32) -> FontId {
    FontId::monospace(size)
}

/// 载入系统字体：界面用微软雅黑，代码用 Cascadia Mono，粗体用微软雅黑粗体。
pub fn setup(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let load = |fonts: &mut egui::FontDefinitions, name: &str, files: &[&str]| -> bool {
        for f in files {
            if let Ok(bytes) = std::fs::read(format!(r"C:\Windows\Fonts\{f}")) {
                fonts.font_data.insert(name.into(), egui::FontData::from_owned(bytes).into());
                return true;
            }
        }
        false
    };
    let ui_ok = load(&mut fonts, "ui", &["msyh.ttc"]);
    let cjk_ok = load(&mut fonts, "cjk", &["msyh.ttc", "simsun.ttc"]);
    let bold_ok = load(&mut fonts, "bold", &["msyhbd.ttc"]);
    let mono_ok = load(&mut fonts, "mono", &["CascadiaMono.ttf", "consola.ttf"]);

    let prop = fonts.families.entry(FontFamily::Proportional).or_default();
    if ui_ok {
        prop.insert(0, "ui".into());
    }
    if cjk_ok {
        prop.push("cjk".into());
    }
    let mono = fonts.families.entry(FontFamily::Monospace).or_default();
    if mono_ok {
        mono.insert(0, "mono".into());
    }
    if cjk_ok {
        mono.push("cjk".into());
    }
    let mut b = Vec::new();
    if bold_ok {
        b.push("bold".to_string());
    }
    b.extend(fonts.families[&FontFamily::Proportional].iter().cloned());
    fonts.families.insert(bold(), b);
    ctx.set_fonts(fonts);

    let mut v = egui::Visuals::light();
    v.panel_fill = BG;
    v.window_fill = CARD;
    v.override_text_color = Some(INK);
    v.selection.bg_fill = ACCENT_SOFT;
    v.selection.stroke = Stroke::new(1.0, ACCENT);
    v.extreme_bg_color = CARD;
    ctx.set_visuals(v);
    ctx.all_styles_mut(|s| {
        s.text_styles.insert(egui::TextStyle::Body, ui_font(13.5));
        s.text_styles.insert(egui::TextStyle::Button, ui_font(13.5));
        s.text_styles.insert(egui::TextStyle::Small, ui_font(11.5));
        s.text_styles.insert(egui::TextStyle::Monospace, mono_font(13.0));
        s.spacing.item_spacing = vec2(6.0, 6.0);
    });
}

// ---------------------------------------------------------------- 图标

#[derive(Clone, Copy)]
pub enum Icon {
    Up,
    Down,
    ToRight,
    ToLeft,
    Refresh,
    Save,
    Filter,
    Expand,
    Collapse,
    Text,
    Swap,
    Folder,
    File,
    Plus,
    Close,
    Equal,
    Compare,
}

/// 在 rect 里画一个 16×16 坐标系的线条图标。
pub fn paint_icon(p: &egui::Painter, rect: Rect, icon: Icon, color: Color32) {
    let s = rect.width() / 16.0;
    let o = rect.min;
    let pt = |x: f32, y: f32| -> Pos2 { pos2(o.x + x * s, o.y + y * s) };
    let st = Stroke::new(1.5 * s.max(0.9), color);
    let line = |pts: &[(f32, f32)]| {
        p.line(pts.iter().map(|&(x, y)| pt(x, y)).collect(), st);
    };
    match icon {
        Icon::Up => {
            line(&[(8.0, 13.0), (8.0, 3.0)]);
            line(&[(3.5, 7.5), (8.0, 3.0), (12.5, 7.5)]);
        }
        Icon::Down => {
            line(&[(8.0, 3.0), (8.0, 13.0)]);
            line(&[(3.5, 8.5), (8.0, 13.0), (12.5, 8.5)]);
        }
        Icon::ToRight => {
            line(&[(2.0, 8.0), (13.0, 8.0)]);
            line(&[(9.0, 4.0), (13.0, 8.0), (9.0, 12.0)]);
        }
        Icon::ToLeft => {
            line(&[(14.0, 8.0), (3.0, 8.0)]);
            line(&[(7.0, 4.0), (3.0, 8.0), (7.0, 12.0)]);
        }
        Icon::Refresh => {
            // 大半圈圆弧 + 箭头
            let c = (8.0, 8.0);
            let pts: Vec<(f32, f32)> = (0..=20)
                .map(|i| {
                    let a = (-40.0 + i as f32 * 14.0_f32).to_radians();
                    (c.0 + 5.0 * a.cos(), c.1 + 5.0 * a.sin())
                })
                .collect();
            line(&pts);
            line(&[(12.8, 2.6), (12.8, 5.6), (9.8, 5.6)]);
        }
        Icon::Save => {
            line(&[(3.0, 3.0), (11.0, 3.0), (13.0, 5.0), (13.0, 13.0), (3.0, 13.0), (3.0, 3.0)]);
            line(&[(5.5, 3.0), (5.5, 6.0), (10.5, 6.0), (10.5, 3.0)]);
            line(&[(5.0, 13.0), (5.0, 9.0), (11.0, 9.0), (11.0, 13.0)]);
        }
        Icon::Filter => {
            line(&[(2.0, 3.0), (14.0, 3.0), (9.5, 8.5), (9.5, 13.0), (6.5, 14.0), (6.5, 8.5), (2.0, 3.0)]);
        }
        Icon::Compare => {
            line(&[(2.0, 3.0), (7.0, 3.0), (7.0, 13.0), (2.0, 13.0), (2.0, 3.0)]);
            line(&[(9.0, 3.0), (14.0, 3.0), (14.0, 13.0), (9.0, 13.0), (9.0, 3.0)]);
            line(&[(3.5, 6.0), (5.5, 6.0)]);
            line(&[(10.5, 6.0), (12.5, 6.0)]);
            line(&[(3.5, 9.0), (5.5, 9.0)]);
            line(&[(10.5, 9.0), (12.5, 9.0)]);
        }
        Icon::Equal => {
            line(&[(3.0, 6.0), (13.0, 6.0)]);
            line(&[(3.0, 10.5), (13.0, 10.5)]);
        }
        Icon::Expand => line(&[(4.0, 6.0), (8.0, 10.0), (12.0, 6.0)]),
        Icon::Collapse => line(&[(4.0, 10.0), (8.0, 6.0), (12.0, 10.0)]),
        Icon::Text => {
            line(&[(3.0, 4.0), (13.0, 4.0)]);
            line(&[(3.0, 8.0), (13.0, 8.0)]);
            line(&[(3.0, 12.0), (9.0, 12.0)]);
        }
        Icon::Swap => {
            line(&[(2.0, 5.0), (13.0, 5.0), (10.0, 2.0)]);
            line(&[(14.0, 11.0), (3.0, 11.0), (6.0, 14.0)]);
        }
        Icon::Folder => {
            line(&[(1.5, 4.5), (1.5, 12.5), (14.5, 12.5), (14.5, 5.5), (8.0, 5.5), (6.5, 3.5), (1.5, 3.5), (1.5, 4.5)]);
        }
        Icon::File => {
            line(&[(3.5, 1.5), (9.5, 1.5), (12.5, 4.5), (12.5, 14.5), (3.5, 14.5), (3.5, 1.5)]);
            line(&[(9.5, 1.5), (9.5, 4.5), (12.5, 4.5)]);
        }
        Icon::Plus => {
            line(&[(8.0, 3.0), (8.0, 13.0)]);
            line(&[(3.0, 8.0), (13.0, 8.0)]);
        }
        Icon::Close => {
            line(&[(4.0, 4.0), (12.0, 12.0)]);
            line(&[(12.0, 4.0), (4.0, 12.0)]);
        }
    }
}

// ---------------------------------------------------------------- 按钮

#[derive(Clone, Copy, PartialEq)]
pub enum Btn {
    /// 白底描边按钮
    Normal,
    /// 主色实心按钮
    Primary,
}

/// 工具栏按钮：图标 + 文字，高 32，圆角 8。
/// 工具栏按钮：图标在上、文字在下，平的，没有边框。选中时浅蓝底。
pub fn tool_button(ui: &mut Ui, icon: Icon, text: &str, selected: bool, enabled: bool) -> Response {
    let font = ui_font(12.0);
    let galley = ui.painter().layout_no_wrap(text.to_owned(), font, INK);
    let size = vec2((galley.size().x + 16.0).max(54.0), 50.0);
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(size, sense);
    let hovered = enabled && resp.hovered();
    let p = ui.painter();
    if selected {
        p.rect_filled(rect, CornerRadius::same(6), ACCENT_SOFT);
    } else if hovered {
        p.rect_filled(rect, CornerRadius::same(6), HOVER);
    }
    let mut fg = if selected { ACCENT } else { INK2 };
    if !enabled {
        fg = fg.gamma_multiply(0.35);
    }
    let ir = Rect::from_center_size(pos2(rect.center().x, rect.min.y + 17.0), vec2(20.0, 20.0));
    paint_icon(p, ir, icon, fg);
    p.galley(pos2(rect.center().x - galley.size().x / 2.0, rect.min.y + 31.0), galley, fg);
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

/// 一个只有图标的小按钮：悬停时出现浅灰底。
pub fn icon_button(ui: &Ui, p: &egui::Painter, r: Rect, icon: Icon, color: Color32, enabled: bool, id: impl std::hash::Hash + std::fmt::Debug, tip: &str) -> Response {
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let resp = ui.interact(r, ui.scope_id().with(id), sense).on_hover_text(tip);
    if enabled && resp.hovered() {
        p.rect_filled(r, CornerRadius::same(6), HOVER);
    }
    let pad = (r.width() - 16.0) / 2.0;
    paint_icon(p, r.shrink(pad.max(2.0)), icon, color);
    resp
}

pub fn button(ui: &mut Ui, icon: Option<Icon>, text: &str, kind: Btn, enabled: bool) -> Response {
    let font = ui_font(13.5);
    let galley = ui.painter().layout_no_wrap(text.to_owned(), font, INK);
    let icon_w = if icon.is_some() { 15.0 } else { 0.0 };
    let gap = if icon.is_some() && !text.is_empty() { 6.0 } else { 0.0 };
    let pad = if text.is_empty() { 9.0 } else { 12.0 };
    let size = vec2(pad * 2.0 + icon_w + gap + galley.size().x, 32.0);
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(size, sense);
    let hovered = enabled && resp.hovered();
    let (mut fill, stroke, mut fg) = match kind {
        Btn::Normal => (CARD, Stroke::new(1.0, BORDER), INK2),
        Btn::Primary => (ACCENT, Stroke::NONE, Color32::WHITE),
    };
    if hovered {
        fill = match kind {
            Btn::Normal => HOVER,
            Btn::Primary => Color32::from_rgb(0x4A, 0x5A, 0xE0),
        };
    }
    if !enabled {
        fg = fg.gamma_multiply(0.4);
        if kind == Btn::Primary {
            fill = fill.gamma_multiply(0.45);
        }
    }
    let p = ui.painter();
    p.rect(rect, CornerRadius::same(8), fill, stroke, egui::StrokeKind::Inside);
    let mut x = rect.min.x + pad;
    if let Some(ic) = icon {
        paint_icon(p, Rect::from_min_size(pos2(x, rect.center().y - 7.5), vec2(15.0, 15.0)), ic, fg);
        x += icon_w + gap;
    }
    p.galley(pos2(x, rect.center().y - galley.size().y / 2.0), galley, fg);
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

/// 竖分隔线。
pub fn separator(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(13.0, 32.0), Sense::hover());
    ui.painter().vline(rect.center().x, rect.shrink2(vec2(0.0, 7.0)).y_range(), Stroke::new(1.0, BORDER));
}

/// 白色圆角卡片底。
pub fn card(p: &egui::Painter, rect: Rect) {
    p.rect(rect, CornerRadius::same(10), CARD, Stroke::new(1.0, BORDER), egui::StrokeKind::Inside);
}

/// 斜线填充（某一侧没有对应行时用）。
pub fn hatch(p: &egui::Painter, rect: Rect) {
    let p = p.with_clip_rect(rect.intersect(p.clip_rect()));
    let step = 7.0;
    let h = rect.height();
    let mut x = rect.min.x - h - (rect.min.x % step);
    while x < rect.max.x {
        p.line_segment([pos2(x, rect.max.y), pos2(x + h, rect.min.y)], Stroke::new(1.0, HATCH));
        x += step;
    }
}

/// 软件标志：两个错开叠在一起的圆角方块。
pub fn logo(p: &egui::Painter, at: Pos2) {
    let a = Rect::from_min_size(at + vec2(0.0, 1.0), vec2(12.0, 14.0));
    let b = Rect::from_min_size(at + vec2(8.0, 1.0), vec2(12.0, 14.0));
    p.rect_filled(a, CornerRadius::same(3), ACCENT);
    p.rect_filled(b, CornerRadius::same(3), TEAL_LOGO.gamma_multiply(0.85));
}

/// 拖放文件时 Windows 不给程序发鼠标移动消息，egui 记的鼠标位置是旧的。
/// 这里直接问系统鼠标现在在哪，换算成窗口里的坐标。
pub fn drop_cursor(ctx: &egui::Context) -> Option<Pos2> {
    #[cfg(windows)]
    {
        #[repr(C)]
        struct Point {
            x: i32,
            y: i32,
        }
        #[link(name = "user32")]
        unsafe extern "system" {
            fn GetCursorPos(p: *mut Point) -> i32;
        }
        let mut pt = Point { x: 0, y: 0 };
        if unsafe { GetCursorPos(&mut pt) } == 0 {
            return None;
        }
        let inner = ctx.input(|i| i.viewport().inner_rect)?;
        let ppp = ctx.pixels_per_point();
        Some(pos2(pt.x as f32 / ppp - inner.min.x, pt.y as f32 / ppp - inner.min.y))
    }
    #[cfg(not(windows))]
    {
        let _ = ctx;
        None
    }
}

/// 实心箭头（约 15×12），以 c 为中心。right 为真朝右，否则朝左。
pub fn solid_arrow(p: &egui::Painter, c: Pos2, right: bool, color: Color32) {
    let f = |x: f32, y: f32| pos2(if right { c.x + x } else { c.x - x }, c.y + y);
    let shaft = [f(-7.0, -2.0), f(1.0, -2.0), f(1.0, 2.0), f(-7.0, 2.0)];
    let head = [f(0.0, -6.0), f(7.5, 0.0), f(0.0, 6.0)];
    p.add(egui::Shape::convex_polygon(shaft.to_vec(), color, Stroke::NONE));
    p.add(egui::Shape::convex_polygon(head.to_vec(), color, Stroke::NONE));
}
