//! 文件夹对比：列出两边多了、少了、不同的文件，可以把文件复制到另一边。

use eframe::egui::{self, Color32};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq)]
enum Status {
    OnlyLeft,
    OnlyRight,
    Same,
    Different,
}

impl Status {
    fn label(self) -> (&'static str, Color32) {
        match self {
            Status::OnlyLeft => ("只在左边", Color32::from_rgb(220, 90, 90)),
            Status::OnlyRight => ("只在右边", Color32::from_rgb(90, 180, 90)),
            Status::Same => ("相同", Color32::GRAY),
            Status::Different => ("不同", Color32::from_rgb(220, 160, 40)),
        }
    }
}

struct Entry {
    rel: PathBuf,
    status: Status,
}

#[derive(Clone, Copy, PartialEq)]
enum Dir {
    ToRight,
    ToLeft,
}

#[derive(Default)]
pub struct FolderCompare {
    left: String,
    right: String,
    entries: Vec<Entry>,
    hide_same: bool,
    compared: bool,
    message: Option<String>,
    /// 等待确认覆盖的复制操作（条目序号，方向）。
    pending: Option<(usize, Dir)>,
}

impl FolderCompare {
    pub fn set_paths(&mut self, a: &Path, b: &Path) {
        self.left = a.display().to_string();
        self.right = b.display().to_string();
    }

    pub fn compare(&mut self) {
        self.entries.clear();
        self.message = None;
        self.pending = None;
        self.compared = false;
        let (l, r) = (PathBuf::from(&self.left), PathBuf::from(&self.right));
        let mut lset = BTreeSet::new();
        let mut rset = BTreeSet::new();
        if let Err(e) = collect(&l, &l, &mut lset).and_then(|_| collect(&r, &r, &mut rset)) {
            self.message = Some(e.to_string());
            return;
        }
        for rel in lset.union(&rset) {
            let status = match (lset.contains(rel), rset.contains(rel)) {
                (true, false) => Status::OnlyLeft,
                (false, true) => Status::OnlyRight,
                _ => compare_files(&l.join(rel), &r.join(rel)),
            };
            self.entries.push(Entry { rel: rel.clone(), status });
        }
        self.compared = true;
    }

    fn copy(&mut self, idx: usize, dir: Dir) {
        let rel = &self.entries[idx].rel;
        let (from, to) = match dir {
            Dir::ToRight => (Path::new(&self.left).join(rel), Path::new(&self.right).join(rel)),
            Dir::ToLeft => (Path::new(&self.right).join(rel), Path::new(&self.left).join(rel)),
        };
        let result = to
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|_| std::fs::copy(&from, &to));
        match result {
            Ok(_) => self.entries[idx].status = Status::Same,
            Err(e) => self.message = Some(format!("复制失败：{e}")),
        }
    }

    /// 返回 Some((左文件, 右文件)) 表示用户想打开文本对比。
    pub fn ui(&mut self, ui: &mut egui::Ui) -> Option<(PathBuf, PathBuf)> {
        let mut do_compare = false;
        for (label, path) in [("左：", &mut self.left), ("右：", &mut self.right)] {
            ui.horizontal(|ui| {
                ui.label(label);
                let edit = egui::TextEdit::singleline(path).desired_width(ui.available_width() - 80.0);
                if ui.add(edit).lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    do_compare = true;
                }
                if ui.button("浏览…").clicked() {
                    if let Some(p) = rfd::FileDialog::new().pick_folder() {
                        *path = p.display().to_string();
                    }
                }
            });
        }
        ui.horizontal(|ui| {
            if ui.button("对比").clicked() {
                do_compare = true;
            }
            ui.checkbox(&mut self.hide_same, "隐藏相同的文件");
        });
        if do_compare && !self.left.is_empty() && !self.right.is_empty() {
            self.compare();
        }
        if let Some(msg) = &self.message {
            ui.colored_label(Color32::from_rgb(220, 120, 60), msg);
        }
        ui.separator();
        if !self.compared {
            ui.label("选择左右两个文件夹，然后点“对比”。");
            return None;
        }
        let diff_count = self.entries.iter().filter(|e| e.status != Status::Same).count();
        ui.label(format!("共 {} 个文件，{} 个有差异", self.entries.len(), diff_count));

        let mut open = None;
        let mut copy = None;
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            egui::Grid::new("folder_grid").striped(true).num_columns(3).show(ui, |ui| {
                for (i, e) in self.entries.iter().enumerate() {
                    if self.hide_same && e.status == Status::Same {
                        continue;
                    }
                    let (text, color) = e.status.label();
                    ui.colored_label(color, text);
                    ui.label(e.rel.display().to_string());
                    ui.horizontal(|ui| {
                        if self.pending.is_some_and(|(p, _)| p == i) {
                            ui.label("会覆盖另一边的文件，确定？");
                            if ui.button("确定").clicked() {
                                copy = self.pending;
                            }
                            if ui.button("取消").clicked() {
                                self.pending = None;
                            }
                            return;
                        }
                        if e.status == Status::Different && ui.button("查看差异").clicked() {
                            open = Some((Path::new(&self.left).join(&e.rel), Path::new(&self.right).join(&e.rel)));
                        }
                        if matches!(e.status, Status::OnlyLeft | Status::Different)
                            && ui.button("→").on_hover_text("复制到右边").clicked()
                        {
                            if e.status == Status::Different {
                                self.pending = Some((i, Dir::ToRight));
                            } else {
                                copy = Some((i, Dir::ToRight));
                            }
                        }
                        if matches!(e.status, Status::OnlyRight | Status::Different)
                            && ui.button("←").on_hover_text("复制到左边").clicked()
                        {
                            if e.status == Status::Different {
                                self.pending = Some((i, Dir::ToLeft));
                            } else {
                                copy = Some((i, Dir::ToLeft));
                            }
                        }
                    });
                    ui.end_row();
                }
            });
        });
        if let Some((i, dir)) = copy {
            self.pending = None;
            self.copy(i, dir);
        }
        open
    }
}

/// 递归收集 dir 下所有文件，存成相对 root 的路径。
fn collect(root: &Path, dir: &Path, out: &mut BTreeSet<PathBuf>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            collect(root, &path, out)?;
        } else if let Ok(rel) = path.strip_prefix(root) {
            out.insert(rel.to_path_buf());
        }
    }
    Ok(())
}

fn compare_files(a: &Path, b: &Path) -> Status {
    let same_size = match (std::fs::metadata(a), std::fs::metadata(b)) {
        (Ok(ma), Ok(mb)) => ma.len() == mb.len(),
        _ => false,
    };
    if same_size && std::fs::read(a).ok() == std::fs::read(b).ok() {
        Status::Same
    } else {
        Status::Different
    }
}
