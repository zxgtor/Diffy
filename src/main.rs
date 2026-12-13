#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod folder;
mod hex;
mod picture;
mod text;
mod theme;

use eframe::egui::{self, CornerRadius, Rect, Sense, Stroke, pos2, vec2};
use std::path::{Path, PathBuf};
use theme::*;

enum Tab {
    Text(text::TextCompare),
    Folder(folder::FolderCompare),
    Hex(hex::HexCompare),
    Image(picture::ImageCompare),
}

impl Tab {
    fn title(&self) -> String {
        match self {
            Tab::Text(t) => t.title().unwrap_or_else(|| "New Text Compare".into()),
            Tab::Folder(f) => f.title().unwrap_or_else(|| "New Folder Compare".into()),
            Tab::Hex(h) => h.title().unwrap_or_else(|| "New Hex Compare".into()),
            Tab::Image(i) => i.title().unwrap_or_else(|| "New Image Compare".into()),
        }
    }
}

struct DiffyApp {
    tabs: Vec<Tab>,
    active: usize,
}

impl DiffyApp {
    fn new(args: Vec<PathBuf>) -> Self {
        let tab = match args.as_slice() {
            [a, b] if a.is_dir() && b.is_dir() => {
                let mut f = folder::FolderCompare::default();
                f.set_paths(a, b);
                f.open();
                Tab::Folder(f)
            }
            [a, b] => file_tab(a, b),
            // 主要用途是文件夹对比：默认打开文件夹对比；文本对比从文件夹里选中文件再打开
            _ => Tab::Folder(folder::FolderCompare::default()),
        };
        Self { tabs: vec![tab], active: 0 }
    }

    fn tab_bar(&mut self, ui: &mut egui::Ui) {
        let (bar, _) = ui.allocate_exact_size(vec2(ui.available_width(), 44.0), Sense::hover());
        let p = ui.painter().clone();
        logo(&p, pos2(bar.min.x + 16.0, bar.center().y - 8.0));
        p.text(pos2(bar.min.x + 44.0, bar.center().y), egui::Align2::LEFT_CENTER, "Diffy", bold_font(14.0), INK());

        let mut x = bar.min.x + 110.0;
        let mut close = None;
        for (i, tab) in self.tabs.iter().enumerate() {
            let title = tab.title();
            let g = p.layout_no_wrap(title, if i == self.active { bold_font(13.0) } else { ui_font(13.0) }, INK());
            let w = g.size().x + 28.0 + 20.0;
            let r = Rect::from_min_size(pos2(x, bar.center().y - 15.0), vec2(w, 30.0));
            let resp = ui.interact(r, ui.scope_id().with(("tab", i)), Sense::click());
            let on = i == self.active;
            if on {
                p.rect(r, CornerRadius::same(8), CARD(), Stroke::new(1.0, BORDER()), egui::StrokeKind::Inside);
            } else if resp.hovered() {
                p.rect_filled(r, CornerRadius::same(8), HOVER());
            }
            let fg = if on { INK() } else { MUTED() };
            p.galley(pos2(r.min.x + 14.0, r.center().y - g.size().y / 2.0), g, fg);
            // 关闭按钮（只剩一个标签时不显示）
            if self.tabs.len() > 1 && (on || resp.hovered()) {
                let cr = Rect::from_center_size(pos2(r.max.x - 16.0, r.center().y), vec2(16.0, 16.0));
                let cresp = ui.interact(cr, ui.scope_id().with(("tabx", i)), Sense::click());
                if cresp.hovered() {
                    p.rect_filled(cr, CornerRadius::same(4), BORDER());
                }
                paint_icon(&p, cr.shrink(3.0), Icon::Close, FAINT());
                if cresp.clicked() {
                    close = Some(i);
                }
            }
            if resp.clicked() {
                self.active = i;
            }
            x += w + 4.0;
        }
        // “+” 新建一个文件夹对比
        let pr = Rect::from_min_size(pos2(x + 2.0, bar.center().y - 14.0), vec2(28.0, 28.0));
        let presp = ui.interact(pr, ui.scope_id().with("plus"), Sense::click()).on_hover_text("New Folder Compare");
        if presp.hovered() {
            p.rect_filled(pr, CornerRadius::same(8), HOVER());
        }
        paint_icon(&p, pr.shrink(7.0), Icon::Plus, FAINT());
        if presp.clicked() {
            self.tabs.push(Tab::Folder(folder::FolderCompare::default()));
            self.active = self.tabs.len() - 1;
        }
        // 最右边：切换浅色/深色
        let dark = is_dark();
        let tr = Rect::from_center_size(pos2(bar.max.x - 18.0, bar.center().y), vec2(28.0, 28.0));
        let tip = if dark { "Switch to light theme" } else { "Switch to dark theme" };
        let tresp = ui.interact(tr, ui.scope_id().with("theme"), Sense::click()).on_hover_text(tip);
        if tresp.hovered() {
            p.rect_filled(tr, CornerRadius::same(8), HOVER());
        }
        let (c, col) = (tr.center(), if tresp.hovered() { INK() } else { MUTED() });
        if dark {
            // 太阳：圆加 8 条光线
            p.circle_stroke(c, 3.5, Stroke::new(1.5, col));
            for k in 0..8 {
                let d = egui::Vec2::angled(k as f32 * std::f32::consts::FRAC_PI_4);
                p.line_segment([c + d * 6.0, c + d * 8.0], Stroke::new(1.5, col));
            }
        } else {
            // 月亮：一个圆被另一个圆挖掉一块
            p.circle_filled(c, 7.0, col);
            p.circle_filled(c + vec2(3.5, -3.0), 6.0, if tresp.hovered() { HOVER() } else { BG() });
        }
        if tresp.clicked() {
            set_dark(ui.ctx(), !dark);
            save_dark(!dark);
        }
        if let Some(i) = close {
            self.tabs.remove(i);
            if self.active >= self.tabs.len() || self.active > i {
                self.active = self.active.saturating_sub(1);
            }
        }
    }
}

/// 打开两个文件：图片用图片对比，文本文件用文本对比，其他的用二进制对比。
fn file_tab(a: &Path, b: &Path) -> Tab {
    if picture::is_image(a) && picture::is_image(b) {
        let mut i = picture::ImageCompare::default();
        i.set_paths(a, b);
        Tab::Image(i)
    } else if is_binary(a) || is_binary(b) {
        let mut h = hex::HexCompare::default();
        h.set_paths(a, b);
        h.load();
        Tab::Hex(h)
    } else {
        let mut t = text::TextCompare::default();
        t.set_paths(a, b);
        t.load();
        Tab::Text(t)
    }
}

/// 看文件开头 8KB：有 0 字节就当二进制文件。
/// 不按“是不是 UTF-8”判断，因为 GBK 之类的中文文本也该用文本对比打开。
fn is_binary(p: &Path) -> bool {
    use std::io::Read;
    let Ok(f) = std::fs::File::open(p) else { return false };
    let mut buf = Vec::with_capacity(8192);
    if f.take(8192).read_to_end(&mut buf).is_err() {
        return false;
    }
    buf.contains(&0)
}

impl eframe::App for DiffyApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(BG()).inner_margin(egui::Margin { left: 14, right: 14, top: 0, bottom: 0 }))
            .show(ui, |ui| {
                self.tab_bar(ui);
                let mut open = None;
                match &mut self.tabs[self.active] {
                    Tab::Text(t) => t.ui(ui),
                    Tab::Folder(f) => open = f.ui(ui),
                    Tab::Hex(h) => h.ui(ui),
                    Tab::Image(i) => i.ui(ui),
                }
                if let Some((a, b)) = open {
                    self.tabs.push(file_tab(&a, &b));
                    self.active = self.tabs.len() - 1;
                }
            });
    }
}

/// 窗口左上角和任务栏用的图标。
fn window_icon() -> egui::IconData {
    let img = image::load_from_memory(include_bytes!("../assets/icon.png")).expect("bad icon").to_rgba8();
    egui::IconData { width: img.width(), height: img.height(), rgba: img.into_raw() }
}

fn main() -> eframe::Result {
    let args: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Diffy")
            .with_inner_size([1320.0, 820.0])
            .with_min_inner_size([1060.0, 560.0])
            .with_icon(window_icon()),
        ..Default::default()
    };
    eframe::run_native(
        "Diffy",
        options,
        Box::new(|cc| {
            theme::setup(&cc.egui_ctx);
            Ok(Box::new(DiffyApp::new(args)))
        }),
    )
}
