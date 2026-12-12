#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod folder;
mod text;

use eframe::egui;
use std::path::PathBuf;

#[derive(PartialEq)]
enum Mode {
    Text,
    Folder,
}

struct DiffyApp {
    mode: Mode,
    text: text::TextCompare,
    folder: folder::FolderCompare,
}

impl DiffyApp {
    fn new(args: Vec<PathBuf>) -> Self {
        let mut app = Self {
            mode: Mode::Text,
            text: text::TextCompare::default(),
            folder: folder::FolderCompare::default(),
        };
        if let [a, b] = args.as_slice() {
            if a.is_dir() && b.is_dir() {
                app.mode = Mode::Folder;
                app.folder.set_paths(a, b);
                app.folder.compare();
            } else {
                app.text.set_paths(a, b);
                app.text.load();
            }
        }
        app
    }
}

impl eframe::App for DiffyApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        egui::Panel::top("mode_bar").show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.mode, Mode::Text, "文本对比");
                ui.selectable_value(&mut self.mode, Mode::Folder, "文件夹对比");
            });
        });
        egui::CentralPanel::default().show(ui, |ui| match self.mode {
            Mode::Text => self.text.ui(ui),
            Mode::Folder => {
                if let Some((a, b)) = self.folder.ui(ui) {
                    self.text.set_paths(&a, &b);
                    self.text.load();
                    self.mode = Mode::Text;
                }
            }
        });
    }
}

/// egui 自带字体没有中文，借用系统的微软雅黑。
fn install_cjk_font(ctx: &egui::Context) {
    for path in [r"C:\Windows\Fonts\msyh.ttc", r"C:\Windows\Fonts\simsun.ttc"] {
        if let Ok(bytes) = std::fs::read(path) {
            ctx.add_font(egui::epaint::text::FontInsert::new(
                "cjk",
                egui::FontData::from_owned(bytes),
                vec![
                    egui::epaint::text::InsertFontFamily {
                        family: egui::FontFamily::Proportional,
                        priority: egui::epaint::text::FontPriority::Lowest,
                    },
                    egui::epaint::text::InsertFontFamily {
                        family: egui::FontFamily::Monospace,
                        priority: egui::epaint::text::FontPriority::Lowest,
                    },
                ],
            ));
            return;
        }
    }
}

fn main() -> eframe::Result {
    let args: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Diffy")
            .with_inner_size([1200.0, 800.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Diffy",
        options,
        Box::new(|cc| {
            install_cjk_font(&cc.egui_ctx);
            Ok(Box::new(DiffyApp::new(args)))
        }),
    )
}
