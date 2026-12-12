#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod folder;
mod text;
mod theme;

use eframe::egui::{self, CornerRadius, Rect, Sense, Stroke, pos2, vec2};
use std::path::{Path, PathBuf};
use theme::*;

enum Tab {
    Text(text::TextCompare),
    Folder(folder::FolderCompare),
}

impl Tab {
    fn title(&self) -> String {
        match self {
            Tab::Text(t) => t.title().unwrap_or_else(|| "新文本对比".into()),
            Tab::Folder(f) => f.title().unwrap_or_else(|| "新文件夹对比".into()),
        }
    }
}

struct DiffyApp {
    tabs: Vec<Tab>,
    active: usize,
    /// 点了“+”之后显示新建菜单。
    new_menu: bool,
}

impl DiffyApp {
    fn new(args: Vec<PathBuf>) -> Self {
        let tab = match args.as_slice() {
            [a, b] if a.is_dir() && b.is_dir() => {
                let mut f = folder::FolderCompare::default();
                f.set_paths(a, b);
                f.compare();
                Tab::Folder(f)
            }
            [a, b] => Tab::Text(text_tab(a, b)),
            _ => Tab::Text(text::TextCompare::default()),
        };
        Self { tabs: vec![tab], active: 0, new_menu: false }
    }

    fn tab_bar(&mut self, ui: &mut egui::Ui) {
        let (bar, _) = ui.allocate_exact_size(vec2(ui.available_width(), 44.0), Sense::hover());
        let p = ui.painter().clone();
        logo(&p, pos2(bar.min.x + 16.0, bar.center().y - 8.0));
        p.text(pos2(bar.min.x + 44.0, bar.center().y), egui::Align2::LEFT_CENTER, "Diffy", bold_font(14.0), INK);

        let mut x = bar.min.x + 110.0;
        let mut close = None;
        for (i, tab) in self.tabs.iter().enumerate() {
            let title = tab.title();
            let g = p.layout_no_wrap(title, if i == self.active { bold_font(13.0) } else { ui_font(13.0) }, INK);
            let w = g.size().x + 28.0 + 20.0;
            let r = Rect::from_min_size(pos2(x, bar.center().y - 15.0), vec2(w, 30.0));
            let resp = ui.interact(r, ui.scope_id().with(("tab", i)), Sense::click());
            let on = i == self.active;
            if on {
                p.rect(r, CornerRadius::same(8), CARD, Stroke::new(1.0, BORDER), egui::StrokeKind::Inside);
            } else if resp.hovered() {
                p.rect_filled(r, CornerRadius::same(8), HOVER);
            }
            let fg = if on { INK } else { MUTED };
            p.galley(pos2(r.min.x + 14.0, r.center().y - g.size().y / 2.0), g, fg);
            // 关闭按钮（只剩一个标签时不显示）
            if self.tabs.len() > 1 && (on || resp.hovered()) {
                let cr = Rect::from_center_size(pos2(r.max.x - 16.0, r.center().y), vec2(16.0, 16.0));
                let cresp = ui.interact(cr, ui.scope_id().with(("tabx", i)), Sense::click());
                if cresp.hovered() {
                    p.rect_filled(cr, CornerRadius::same(4), BORDER);
                }
                paint_icon(&p, cr.shrink(3.0), Icon::Close, FAINT);
                if cresp.clicked() {
                    close = Some(i);
                }
            }
            if resp.clicked() {
                self.active = i;
            }
            x += w + 4.0;
        }
        // “+” 新建
        let pr = Rect::from_min_size(pos2(x + 2.0, bar.center().y - 14.0), vec2(28.0, 28.0));
        let presp = ui.interact(pr, ui.scope_id().with("plus"), Sense::click());
        if presp.hovered() || self.new_menu {
            p.rect_filled(pr, CornerRadius::same(8), HOVER);
        }
        paint_icon(&p, pr.shrink(7.0), Icon::Plus, FAINT);
        if presp.clicked() {
            self.new_menu = !self.new_menu;
        }
        if self.new_menu {
            let mut child = ui.new_child(
                egui::UiBuilder::new().max_rect(Rect::from_min_size(pos2(pr.max.x + 6.0, bar.min.y + 6.0), vec2(400.0, 32.0))),
            );
            child.horizontal(|ui| {
                if button(ui, Some(Icon::Text), "文本对比", Btn::Normal, true).clicked() {
                    self.tabs.push(Tab::Text(text::TextCompare::default()));
                    self.active = self.tabs.len() - 1;
                    self.new_menu = false;
                }
                if button(ui, Some(Icon::Folder), "文件夹对比", Btn::Normal, true).clicked() {
                    self.tabs.push(Tab::Folder(folder::FolderCompare::default()));
                    self.active = self.tabs.len() - 1;
                    self.new_menu = false;
                }
            });
        }
        if let Some(i) = close {
            self.tabs.remove(i);
            if self.active >= self.tabs.len() || self.active > i {
                self.active = self.active.saturating_sub(1);
            }
        }
    }
}

fn text_tab(a: &Path, b: &Path) -> text::TextCompare {
    let mut t = text::TextCompare::default();
    t.set_paths(a, b);
    t.load();
    t
}

impl eframe::App for DiffyApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(BG).inner_margin(egui::Margin { left: 14, right: 14, top: 0, bottom: 0 }))
            .show(ui, |ui| {
                self.tab_bar(ui);
                let mut open = None;
                match &mut self.tabs[self.active] {
                    Tab::Text(t) => t.ui(ui),
                    Tab::Folder(f) => open = f.ui(ui),
                }
                if let Some((a, b)) = open {
                    self.tabs.push(Tab::Text(text_tab(&a, &b)));
                    self.active = self.tabs.len() - 1;
                }
            });
    }
}

fn main() -> eframe::Result {
    let args: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Diffy")
            .with_inner_size([1320.0, 820.0])
            .with_min_inner_size([900.0, 500.0]),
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
