//! 图片对比：上面左右两张原图，下面一张合并的差异图（相同的像素淡成浅灰，不同的标红）。
//! 三张图一起缩放、一起拖动。两张图都从左上角对齐，同一个坐标就是同一个像素。

use crate::theme::*;
use eframe::egui::{self, Color32, CornerRadius, Rect, Sense, Stroke, TextureHandle, Vec2, pos2, vec2};
use image::RgbaImage;
use std::path::Path;
use std::time::{Duration, Instant, SystemTime};

const HEADER_H: f32 = 72.0;
const GUTTER: f32 = 20.0;
const STATUS_H: f32 = 34.0;
const MIN_ZOOM: f32 = 0.02;
const MAX_ZOOM: f32 = 64.0;

/// 不同像素的颜色；只在一张图里有的地方（尺寸不同时）用橙色。
const DIFF_PX: [u8; 4] = [0xE5, 0x1E, 0x1E, 0xFF];
const ONLY_PX: [u8; 4] = [0xFF, 0x9A, 0x00, 0xFF];

const EXTS: [&str; 9] = ["png", "jpg", "jpeg", "bmp", "gif", "webp", "ico", "tif", "tiff"];

/// 按扩展名判断是不是图片。
pub fn is_image(p: &Path) -> bool {
    p.extension().and_then(|e| e.to_str()).is_some_and(|e| EXTS.contains(&e.to_ascii_lowercase().as_str()))
}

#[derive(Default)]
struct Side {
    path: String,
    /// 路径框里正在编辑的文字，按回车才生效。
    edit: String,
    img: Option<RgbaImage>,
    tex: Option<TextureHandle>,
    size: u64,
    mtime: Option<SystemTime>,
}

impl Side {
    fn load(&mut self, ctx: &egui::Context) -> Result<(), String> {
        self.img = None;
        self.tex = None;
        let md = std::fs::metadata(&self.path).map_err(|e| format!("{}: {e}", self.path))?;
        self.size = md.len();
        self.mtime = md.modified().ok();
        let img = image::open(&self.path).map_err(|e| format!("{}: {e}", self.path))?.to_rgba8();
        let max = ctx.input(|i| i.max_texture_side) as u32;
        if img.width() > max || img.height() > max {
            return Err(format!("{}: image is too large to show ({} × {})", self.path, img.width(), img.height()));
        }
        self.tex = Some(ctx.load_texture(&self.path, color_image(img.width(), img.height(), img.as_raw()), tex_options()));
        self.img = Some(img);
        Ok(())
    }

    fn dims(&self) -> Vec2 {
        self.img.as_ref().map_or(Vec2::ZERO, |i| vec2(i.width() as f32, i.height() as f32))
    }

    fn pixel(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        let img = self.img.as_ref()?;
        (x < img.width() && y < img.height()).then(|| img.get_pixel(x, y).0)
    }

    fn info(&self) -> Vec<String> {
        let mut v = Vec::new();
        if let Some(img) = &self.img {
            v.push(format!("{} × {}", img.width(), img.height()));
        }
        v.push(format!("{} bytes", group_digits(self.size)));
        if let Some(t) = self.mtime {
            let dt: chrono::DateTime<chrono::Local> = t.into();
            v.push(dt.format("%Y-%m-%d %H:%M:%S").to_string());
        }
        v
    }
}

#[derive(Default)]
pub struct ImageCompare {
    left: Side,
    right: Side,
    loaded: bool,
    /// 路径设好了，下一帧载入（载入图片要用到 egui 的上下文）。
    needs_load: bool,
    message: Option<String>,
    diff_tex: Option<TextureHandle>,
    diff_px: u64,
    total_px: u64,
    /// None 表示适应窗口。
    zoom: Option<f32>,
    /// 视图中心对着图片的哪个点（像素坐标）。
    center: Vec2,
    /// 鼠标指着的像素。
    hover: Option<(u32, u32)>,
    /// 上一帧实际用的缩放比例（适应窗口时算出来的）。
    shown_zoom: f32,
    /// 适应窗口时的缩放比例：三个视图里最小的那个，保证三张图一样大。
    fit: f32,
    load_time: Option<Duration>,
}

impl ImageCompare {
    pub fn set_paths(&mut self, a: &Path, b: &Path) {
        self.left.path = a.display().to_string();
        self.right.path = b.display().to_string();
        self.needs_load = true;
    }

    pub fn title(&self) -> Option<String> {
        let name = |p: &str| Path::new(p).file_name().map(|s| s.to_string_lossy().into_owned());
        name(&self.right.path).or_else(|| name(&self.left.path))
    }

    fn load(&mut self, ctx: &egui::Context) {
        let t0 = Instant::now();
        self.needs_load = false;
        self.left.edit = self.left.path.clone();
        self.right.edit = self.right.path.clone();
        self.loaded = false;
        self.message = None;
        self.diff_tex = None;
        self.zoom = None;
        if self.left.path.is_empty() || self.right.path.is_empty() {
            return;
        }
        if let Err(e) = self.left.load(ctx).and_then(|_| self.right.load(ctx)) {
            self.message = Some(e);
            return;
        }
        let (a, b) = (self.left.img.as_ref().unwrap(), self.right.img.as_ref().unwrap());
        let (w, h, raw, diff) = diff_image(a, b);
        self.diff_px = diff;
        self.total_px = w as u64 * h as u64;
        self.diff_tex = Some(ctx.load_texture("diffy-diff", color_image(w, h, &raw), tex_options()));
        self.center = self.full() / 2.0;
        self.loaded = true;
        self.load_time = Some(t0.elapsed());
    }

    /// 两张图合起来的范围（取最大的宽和高）。
    fn full(&self) -> Vec2 {
        self.left.dims().max(self.right.dims())
    }

    fn fit_zoom(&self, rect: Rect) -> f32 {
        let f = self.full();
        if f.x <= 0.0 || f.y <= 0.0 {
            return 1.0;
        }
        // 比窗口小的图按原大小显示，大的缩小到放得下
        (rect.width() / f.x).min(rect.height() / f.y).min(1.0)
    }

    fn set_zoom(&mut self, z: f32) {
        self.zoom = Some(z.clamp(MIN_ZOOM, MAX_ZOOM));
    }

    pub fn ui(&mut self, ui: &mut egui::Ui) {
        if self.needs_load {
            self.load(ui.ctx());
        }
        self.toolbar(ui);
        ui.add_space(6.0);
        let full = ui.available_rect_before_wrap();
        let status = Rect::from_min_max(pos2(full.min.x, full.max.y - STATUS_H), full.max);
        let panes = Rect::from_min_max(full.min, pos2(full.max.x, status.min.y));
        ui.allocate_rect(full, Sense::hover());
        self.hover = None;
        self.panes(ui, panes);
        self.status_bar(ui, status);
    }

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        let ok = self.loaded;
        ui.horizontal(|ui| {
            if tool_button(ui, Icon::Fit, "Fit", self.zoom.is_none(), ok).clicked() {
                self.zoom = None;
                self.center = self.full() / 2.0;
            }
            if tool_button(ui, Icon::Actual, "100%", self.zoom == Some(1.0), ok).clicked() {
                self.zoom = Some(1.0);
            }
            if tool_button(ui, Icon::Plus, "Zoom In", false, ok).clicked() {
                self.set_zoom(self.shown_zoom * 1.5);
            }
            if tool_button(ui, Icon::Minus, "Zoom Out", false, ok).clicked() {
                self.set_zoom(self.shown_zoom / 1.5);
            }
            separator(ui);
            if tool_button(ui, Icon::Swap, "Swap", false, true).clicked() {
                std::mem::swap(&mut self.left.path, &mut self.right.path);
                self.needs_load = true;
            }
            if tool_button(ui, Icon::Refresh, "Reload", false, true).clicked() {
                self.needs_load = true;
            }
        });
    }

    fn panes(&mut self, ui: &mut egui::Ui, panes: Rect) {
        let p = ui.painter().clone();
        // 载入后：上面左右两张原图，下面一张合并的差异图
        let (top, bottom) = if self.loaded {
            let h = ((panes.height() - GUTTER) / 2.0).max(HEADER_H + 40.0);
            let top = Rect::from_min_size(panes.min, vec2(panes.width(), h));
            (top, Some(Rect::from_min_max(pos2(panes.min.x, top.max.y + GUTTER), panes.max)))
        } else {
            (panes, None)
        };
        let half = (top.width() - GUTTER) / 2.0;
        let lcard = Rect::from_min_size(top.min, vec2(half, top.height()));
        let rcard = Rect::from_min_size(pos2(lcard.max.x + GUTTER, top.min.y), vec2(half, top.height()));
        card(&p, lcard);
        card(&p, rcard);
        let mut reload = false;
        let mut pick = None;
        for (card_r, left) in [(lcard, true), (rcard, false)] {
            let side = if left { &mut self.left } else { &mut self.right };
            let x0 = card_r.min.x + 10.0;
            let y0 = card_r.min.y + 10.0;
            let open_r = Rect::from_min_size(pos2(card_r.max.x - 38.0, y0), vec2(28.0, 28.0));
            let path_r = Rect::from_min_max(pos2(x0, y0), pos2(open_r.min.x - 6.0, y0 + 28.0));
            p.rect_filled(path_r, CornerRadius::same(6), BG());
            p.rect_stroke(path_r, CornerRadius::same(6), Stroke::new(1.0, BORDER()), egui::StrokeKind::Inside);
            let te = egui::TextEdit::singleline(&mut side.edit)
                .font(ui_font(12.5))
                .hint_text("Type an image path and press Enter, or click the folder icon")
                .frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(8, 6)));
            let resp = ui.put(path_r, te);
            if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                side.path = side.edit.trim().trim_matches('"').to_string();
                reload = true;
            }
            if icon_button(ui, &p, open_r, Icon::Folder, FAINT(), true, ("iopen", left), "Open image").clicked() {
                pick = Some(left);
            }
            let y = y0 + 28.0 + 15.0;
            let mut x = x0 + 2.0;
            if side.img.is_some() {
                for item in side.info() {
                    x = p.text(pos2(x, y), egui::Align2::LEFT_CENTER, item, ui_font(12.0), MUTED()).max.x + 16.0;
                }
            }
            p.hline(card_r.x_range(), card_r.min.y + HEADER_H, Stroke::new(1.0, LINE()));
        }
        if let Some(left) = pick {
            let exts: Vec<&str> = EXTS.to_vec();
            if let Some(f) = rfd::FileDialog::new().add_filter("Images", &exts).add_filter("All files", &["*"]).pick_file() {
                let s = f.display().to_string();
                if left { self.left.path = s } else { self.right.path = s }
                reload = true;
            }
        }
        if reload {
            self.needs_load = true;
        }
        if !self.loaded {
            for r in [lcard, rcard] {
                p.text(pos2(r.center().x, r.min.y + HEADER_H + 80.0), egui::Align2::CENTER_CENTER, "Choose images above", ui_font(13.5), FAINT());
            }
            return;
        }
        let Some(dcard) = bottom else { return };
        card(&p, dcard);
        let y = dcard.min.y + 22.0;
        let mut x = dcard.min.x + 14.0;
        x = p.text(pos2(x, y), egui::Align2::LEFT_CENTER, "Difference", bold_font(13.5), INK()).max.x + 24.0;
        for (label, c) in [("Same", Color32::from_gray(0xD8)), ("Different", rgba(DIFF_PX)), ("Only in one image", rgba(ONLY_PX))] {
            p.rect_filled(Rect::from_center_size(pos2(x + 5.0, y), vec2(10.0, 10.0)), CornerRadius::same(2), c);
            x = p.text(pos2(x + 16.0, y), egui::Align2::LEFT_CENTER, label, ui_font(12.0), MUTED()).max.x + 18.0;
        }
        p.hline(dcard.x_range(), dcard.min.y + 44.0, Stroke::new(1.0, LINE()));

        let body = |r: Rect, head: f32| Rect::from_min_max(pos2(r.min.x + 1.0, r.min.y + head + 1.0), pos2(r.max.x - 1.0, r.max.y - 1.0));
        let (lb, rb, db) = (body(lcard, HEADER_H), body(rcard, HEADER_H), body(dcard, 44.0));
        self.fit = self.fit_zoom(lb).min(self.fit_zoom(rb)).min(self.fit_zoom(db));
        let full = self.full();
        let (lt, ld) = (self.left.tex.clone(), self.left.dims());
        let (rt, rd) = (self.right.tex.clone(), self.right.dims());
        let dt = self.diff_tex.clone();
        self.view(ui, lb, lt.as_ref(), ld, "lview");
        self.view(ui, rb, rt.as_ref(), rd, "rview");
        self.view(ui, db, dt.as_ref(), full, "dview");
    }

    /// 在 rect 里画一张图，处理拖动和滚轮缩放。三个视图共用同一个缩放比例和中心点。
    fn view(&mut self, ui: &mut egui::Ui, rect: Rect, tex: Option<&TextureHandle>, dims: Vec2, id: &str) {
        let z = self.zoom.unwrap_or(self.fit);
        self.shown_zoom = z;
        let c = if self.zoom.is_none() { self.full() / 2.0 } else { self.center };
        let p = ui.painter().with_clip_rect(rect);
        checker(&p, rect);
        let origin = rect.center() - c * z;
        if let Some(t) = tex {
            let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
            p.image(t.id(), Rect::from_min_size(origin, dims * z), uv, Color32::WHITE);
        }
        let resp = ui.interact(rect, ui.scope_id().with(id), Sense::drag());
        if resp.dragged() {
            self.zoom = Some(z);
            self.center = c - resp.drag_delta() / z;
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        } else if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
        }
        if let Some(ptr) = resp.hover_pos() {
            // 滚轮缩放，鼠标指着的那一点不动
            let (scroll, pinch) = ui.input(|i| (i.smooth_scroll_delta.y, i.zoom_delta()));
            let factor = (scroll / 300.0).exp() * pinch;
            if factor != 1.0 {
                let q = c + (ptr - rect.center()) / z;
                let nz = (z * factor).clamp(MIN_ZOOM, MAX_ZOOM);
                self.zoom = Some(nz);
                self.center = q - (ptr - rect.center()) / nz;
            }
            let q = c + (ptr - rect.center()) / z;
            let f = self.full();
            if q.x >= 0.0 && q.y >= 0.0 && q.x < f.x && q.y < f.y {
                self.hover = Some((q.x as u32, q.y as u32));
            }
        }
    }

    fn status_bar(&self, ui: &egui::Ui, rect: Rect) {
        let p = ui.painter();
        let y = rect.center().y;
        let mut x = rect.min.x + 4.0;
        if let Some(msg) = &self.message {
            p.text(pos2(x, y), egui::Align2::LEFT_CENTER, msg, ui_font(12.5), DIFF_FG());
            return;
        }
        if !self.loaded {
            return;
        }
        let summary = if self.diff_px == 0 {
            "Identical pixels".to_string()
        } else {
            let pct = self.diff_px as f64 * 100.0 / self.total_px.max(1) as f64;
            format!("{} pixels differ ({pct:.2}%)", group_digits(self.diff_px))
        };
        x = p.text(pos2(x, y), egui::Align2::LEFT_CENTER, summary, ui_font(12.0), INK2()).max.x + 18.0;
        if self.left.dims() != self.right.dims() {
            let (a, b) = (self.left.dims(), self.right.dims());
            let t = format!("Sizes differ: {} × {} vs {} × {}", a.x, a.y, b.x, b.y);
            x = p.text(pos2(x, y), egui::Align2::LEFT_CENTER, t, ui_font(12.0), DIFF_FG()).max.x + 18.0;
        }
        if let Some((hx, hy)) = self.hover {
            let hexc = |px: Option<[u8; 4]>| px.map_or("—".to_string(), |c| format!("#{:02X}{:02X}{:02X}{:02X}", c[0], c[1], c[2], c[3]));
            let (a, b) = (self.left.pixel(hx, hy), self.right.pixel(hx, hy));
            let t = format!("x {hx}, y {hy}    L {}    R {}", hexc(a), hexc(b));
            p.text(pos2(x, y), egui::Align2::LEFT_CENTER, t, mono_font(12.0), if a != b { DIFF_FG() } else { MUTED() });
        }
        let mut right = format!("Zoom {:.0}%", self.shown_zoom * 100.0);
        if let Some(t) = self.load_time {
            right = format!("{right}    Load time: {:.2} s", t.as_secs_f32());
        }
        p.text(pos2(rect.max.x - 4.0, y), egui::Align2::RIGHT_CENTER, right, ui_font(12.0), MUTED());
    }
}

fn rgba(c: [u8; 4]) -> Color32 {
    Color32::from_rgba_unmultiplied(c[0], c[1], c[2], c[3])
}

fn color_image(w: u32, h: u32, raw: &[u8]) -> egui::ColorImage {
    egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], raw)
}

/// 放大时一个像素一个方块，看得清；缩小时平滑。
fn tex_options() -> egui::TextureOptions {
    egui::TextureOptions { magnification: egui::TextureFilter::Nearest, minification: egui::TextureFilter::Linear, ..Default::default() }
}

/// 透明的地方显示浅色棋盘格。
fn checker(p: &egui::Painter, rect: Rect) {
    p.rect_filled(rect, 0.0, pick(Color32::from_gray(0xF4), Color32::from_gray(0x24)));
    let s = 12.0;
    let (cols, rows) = ((rect.width() / s).ceil() as i32, (rect.height() / s).ceil() as i32);
    for j in 0..rows {
        for i in (j % 2..cols).step_by(2) {
            let r = Rect::from_min_size(pos2(rect.min.x + i as f32 * s, rect.min.y + j as f32 * s), vec2(s, s));
            p.rect_filled(r, 0.0, pick(Color32::from_gray(0xE9), Color32::from_gray(0x2C)));
        }
    }
}

/// 算差异图：相同的像素淡成浅灰，不同的标红，只在一张图里有的标橙。返回 (宽, 高, RGBA, 不同像素数)。
fn diff_image(a: &RgbaImage, b: &RgbaImage) -> (u32, u32, Vec<u8>, u64) {
    let (w, h) = (a.width().max(b.width()), a.height().max(b.height()));
    let mut out = Vec::with_capacity(w as usize * h as usize * 4);
    let mut diff = 0u64;
    let get = |img: &RgbaImage, x: u32, y: u32| (x < img.width() && y < img.height()).then(|| img.get_pixel(x, y).0);
    for y in 0..h {
        for x in 0..w {
            let px = match (get(a, x, y), get(b, x, y)) {
                (Some(p), Some(q)) if p == q => {
                    let l = (p[0] as u32 * 299 + p[1] as u32 * 587 + p[2] as u32 * 114) / 1000;
                    let v = (200 + l * 55 / 255) as u8;
                    [v, v, v, 0xFF]
                }
                (Some(_), Some(_)) => {
                    diff += 1;
                    DIFF_PX
                }
                _ => {
                    diff += 1;
                    ONLY_PX
                }
            };
            out.extend_from_slice(&px);
        }
    }
    (w, h, out, diff)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_different_pixels() {
        let mut a = RgbaImage::new(4, 3);
        let mut b = RgbaImage::new(5, 3);
        a.put_pixel(1, 1, image::Rgba([255, 0, 0, 255]));
        b.put_pixel(1, 1, image::Rgba([0, 0, 255, 255]));
        let (w, h, raw, diff) = diff_image(&a, &b);
        assert_eq!((w, h), (5, 3));
        assert_eq!(raw.len(), 5 * 3 * 4);
        // 1 个颜色不同 + 右边多出的一列 3 个
        assert_eq!(diff, 4);
        assert!(is_image(Path::new("a/B.PNG")) && !is_image(Path::new("a.txt")));
    }
}
