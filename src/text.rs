//! 两个文本文件左右并排对比、差异高亮、把差异复制到另一边。

use eframe::egui::{self, Color32, FontId, Rect, Sense, TextFormat, text::LayoutJob, vec2};
use similar::{Algorithm, DiffTag, capture_diff_slices};
use std::ops::Range;
use std::path::Path;

const DEL_BG: Color32 = Color32::from_rgba_premultiplied(60, 16, 16, 60);
const INS_BG: Color32 = Color32::from_rgba_premultiplied(16, 50, 16, 60);
const CHG_BG: Color32 = Color32::from_rgba_premultiplied(55, 42, 8, 60);
const CHG_STRONG: Color32 = Color32::from_rgba_premultiplied(150, 100, 0, 150);
const FILLER_BG: Color32 = Color32::from_rgba_premultiplied(20, 20, 20, 20);

#[derive(Default)]
struct Side {
    path: String,
    lines: Vec<String>,
    eol: &'static str,
    trailing_nl: bool,
    bom: bool,
    /// 文件不是合法 UTF-8，显示时有替换字符，不允许保存。
    lossy: bool,
    dirty: bool,
}

impl Side {
    fn load(&mut self) -> Result<(), String> {
        let bytes = std::fs::read(&self.path).map_err(|e| format!("{}: {e}", self.path))?;
        let (text, lossy) = match String::from_utf8(bytes) {
            Ok(s) => (s, false),
            Err(e) => (String::from_utf8_lossy(e.as_bytes()).into_owned(), true),
        };
        self.bom = text.starts_with('\u{feff}');
        let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
        self.eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
        self.trailing_nl = text.ends_with('\n');
        self.lines = text.lines().map(str::to_owned).collect();
        self.lossy = lossy;
        self.dirty = false;
        Ok(())
    }

    fn save(&mut self) -> Result<(), String> {
        let mut out = String::new();
        if self.bom {
            out.push('\u{feff}');
        }
        out.push_str(&self.lines.join(self.eol));
        if self.trailing_nl && !self.lines.is_empty() {
            out.push_str(self.eol);
        }
        std::fs::write(&self.path, out).map_err(|e| format!("{}: {e}", self.path))?;
        self.dirty = false;
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Equal,
    Delete,
    Insert,
    Replace,
}

struct Row {
    left: Option<usize>,
    right: Option<usize>,
    kind: Kind,
    /// 这一行是某块差异的第一行时，记下差异块编号（用来放复制按钮）。
    hunk_start: Option<usize>,
}

struct Hunk {
    old: Range<usize>,
    new: Range<usize>,
}

enum Action {
    ToRight(usize),
    ToLeft(usize),
}

#[derive(Default)]
pub struct TextCompare {
    left: Side,
    right: Side,
    rows: Vec<Row>,
    hunks: Vec<Hunk>,
    loaded: bool,
    message: Option<String>,
}

impl TextCompare {
    pub fn set_paths(&mut self, a: &Path, b: &Path) {
        self.left.path = a.display().to_string();
        self.right.path = b.display().to_string();
    }

    pub fn load(&mut self) {
        self.loaded = false;
        self.message = None;
        if let Err(e) = self.left.load().and_then(|_| self.right.load()) {
            self.message = Some(e);
            return;
        }
        if self.left.lossy || self.right.lossy {
            self.message = Some("有文件不是 UTF-8 编码，只能查看，不能保存。".into());
        }
        self.loaded = true;
        self.recompute();
    }

    fn recompute(&mut self) {
        self.rows.clear();
        self.hunks.clear();
        let ops = capture_diff_slices(Algorithm::Myers, &self.left.lines, &self.right.lines);
        for op in ops {
            let (tag, old, new) = op.as_tag_tuple();
            let kind = match tag {
                DiffTag::Equal => Kind::Equal,
                DiffTag::Delete => Kind::Delete,
                DiffTag::Insert => Kind::Insert,
                DiffTag::Replace => Kind::Replace,
            };
            let hunk = if kind == Kind::Equal {
                None
            } else {
                self.hunks.push(Hunk { old: old.clone(), new: new.clone() });
                Some(self.hunks.len() - 1)
            };
            let n = old.len().max(new.len());
            for i in 0..n {
                let l = (i < old.len()).then(|| old.start + i);
                let r = (i < new.len()).then(|| new.start + i);
                self.rows.push(Row {
                    left: l,
                    right: r,
                    kind,
                    hunk_start: if i == 0 { hunk } else { None },
                });
            }
        }
    }

    fn apply(&mut self, action: Action) {
        match action {
            Action::ToRight(h) => {
                let Hunk { old, new } = &self.hunks[h];
                let src: Vec<String> = self.left.lines[old.clone()].to_vec();
                self.right.lines.splice(new.clone(), src);
                self.right.dirty = true;
            }
            Action::ToLeft(h) => {
                let Hunk { old, new } = &self.hunks[h];
                let src: Vec<String> = self.right.lines[new.clone()].to_vec();
                self.left.lines.splice(old.clone(), src);
                self.left.dirty = true;
            }
        }
        self.recompute();
    }

    pub fn ui(&mut self, ui: &mut egui::Ui) {
        self.toolbar(ui);
        if let Some(msg) = &self.message {
            ui.colored_label(Color32::from_rgb(220, 120, 60), msg);
        }
        ui.separator();
        if !self.loaded {
            ui.label("选择左右两个文件，然后点“对比”。也可以命令行运行：diffy 文件A 文件B");
            return;
        }
        if self.hunks.is_empty() {
            ui.label("两个文件内容相同。");
        } else {
            ui.label(format!("共 {} 处差异", self.hunks.len()));
        }
        if let Some(a) = self.diff_view(ui) {
            self.apply(a);
        }
    }

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        let mut reload = false;
        for (label, side) in [("左：", &mut self.left), ("右：", &mut self.right)] {
            ui.horizontal(|ui| {
                ui.label(label);
                let edit = egui::TextEdit::singleline(&mut side.path).desired_width(ui.available_width() - 160.0);
                if ui.add(edit).lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    reload = true;
                }
                if ui.button("浏览…").clicked() {
                    if let Some(p) = rfd::FileDialog::new().pick_file() {
                        side.path = p.display().to_string();
                    }
                }
                let can_save = side.dirty && !side.lossy;
                let text = if side.dirty { "保存 *" } else { "保存" };
                if ui.add_enabled(can_save, egui::Button::new(text)).clicked() {
                    if let Err(e) = side.save() {
                        self.message = Some(e);
                    }
                }
            });
        }
        ui.horizontal(|ui| {
            if ui.button("对比").clicked() {
                reload = true;
            }
            if self.left.dirty || self.right.dirty {
                ui.label("（有未保存的修改，重新对比会丢掉）");
            }
        });
        if reload && !self.left.path.is_empty() && !self.right.path.is_empty() {
            self.load();
        }
    }

    fn diff_view(&self, ui: &mut egui::Ui) -> Option<Action> {
        let font = FontId::monospace(13.0);
        let row_h = ui.fonts_mut(|f| f.row_height(&font)) + 2.0;
        let num_w = 48.0;
        let mid_w = 56.0;
        let text_color = ui.visuals().text_color();
        let weak = ui.visuals().weak_text_color();
        let mut action = None;

        egui::ScrollArea::vertical().auto_shrink(false).show_rows(ui, row_h, self.rows.len(), |ui, range| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let w = ui.available_width();
            let half = ((w - mid_w) / 2.0).max(100.0);
            for row in &self.rows[range] {
                let (rect, _) = ui.allocate_exact_size(vec2(w, row_h), Sense::hover());
                let left_rect = Rect::from_min_size(rect.min, vec2(half, row_h));
                let mid_rect = Rect::from_min_size(rect.min + vec2(half, 0.0), vec2(mid_w, row_h));
                let right_rect = Rect::from_min_size(rect.min + vec2(half + mid_w, 0.0), vec2(half, row_h));

                let (l_job, r_job) = self.row_jobs(row, &font, text_color);
                let l_bg = bg_for(row.kind, row.left.is_some(), true);
                let r_bg = bg_for(row.kind, row.right.is_some(), false);
                paint_side(ui, left_rect, num_w, row.left, l_bg, l_job, &font, weak);
                paint_side(ui, right_rect, num_w, row.right, r_bg, r_job, &font, weak);

                if let Some(h) = row.hunk_start {
                    let b1 = Rect::from_min_size(mid_rect.min, vec2(mid_w / 2.0, row_h));
                    let b2 = Rect::from_min_size(mid_rect.min + vec2(mid_w / 2.0, 0.0), vec2(mid_w / 2.0, row_h));
                    if ui.put(b1, egui::Button::new("→").small()).on_hover_text("用左边这块替换右边").clicked() {
                        action = Some(Action::ToRight(h));
                    }
                    if ui.put(b2, egui::Button::new("←").small()).on_hover_text("用右边这块替换左边").clicked() {
                        action = Some(Action::ToLeft(h));
                    }
                }
            }
        });
        action
    }

    /// 生成左右两边这一行要画的文字。修改过的行会再做一次逐字对比，把变化的字加深。
    fn row_jobs(&self, row: &Row, font: &FontId, color: Color32) -> (LayoutJob, LayoutJob) {
        let l = row.left.map(|i| self.left.lines[i].as_str()).unwrap_or("");
        let r = row.right.map(|i| self.right.lines[i].as_str()).unwrap_or("");
        let mut lj = LayoutJob::default();
        let mut rj = LayoutJob::default();
        if row.kind == Kind::Replace && row.left.is_some() && row.right.is_some() {
            let lc: Vec<char> = l.chars().collect();
            let rc: Vec<char> = r.chars().collect();
            for op in capture_diff_slices(Algorithm::Myers, &lc, &rc) {
                let (tag, old, new) = op.as_tag_tuple();
                let (bg, fg) = if tag == DiffTag::Equal {
                    (Color32::TRANSPARENT, color)
                } else {
                    (CHG_STRONG, Color32::WHITE)
                };
                let fmt = TextFormat { font_id: font.clone(), color: fg, background: bg, ..Default::default() };
                if !old.is_empty() {
                    lj.append(&expand_tabs(&lc[old].iter().collect::<String>()), 0.0, fmt.clone());
                }
                if !new.is_empty() {
                    rj.append(&expand_tabs(&rc[new].iter().collect::<String>()), 0.0, fmt);
                }
            }
        } else {
            let fmt = TextFormat { font_id: font.clone(), color, ..Default::default() };
            lj.append(&expand_tabs(l), 0.0, fmt.clone());
            rj.append(&expand_tabs(r), 0.0, fmt);
        }
        (lj, rj)
    }
}

fn expand_tabs(s: &str) -> String {
    s.replace('\t', "    ")
}

fn bg_for(kind: Kind, has_line: bool, left: bool) -> Color32 {
    if !has_line {
        return if kind == Kind::Equal { Color32::TRANSPARENT } else { FILLER_BG };
    }
    match kind {
        Kind::Equal => Color32::TRANSPARENT,
        Kind::Replace => CHG_BG,
        Kind::Delete | Kind::Insert => {
            if left {
                DEL_BG
            } else {
                INS_BG
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_side(
    ui: &egui::Ui,
    rect: Rect,
    num_w: f32,
    line: Option<usize>,
    bg: Color32,
    job: LayoutJob,
    font: &FontId,
    weak: Color32,
) {
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, bg);
    if let Some(i) = line {
        painter.text(
            rect.min + vec2(num_w - 6.0, 1.0),
            egui::Align2::RIGHT_TOP,
            (i + 1).to_string(),
            font.clone(),
            weak,
        );
    }
    let galley = painter.layout_job(job);
    painter.galley(rect.min + vec2(num_w + 4.0, 1.0), galley, Color32::PLACEHOLDER);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_hunk_and_save() {
        let dir = std::env::temp_dir().join("diffy_test");
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b) = (dir.join("a.txt"), dir.join("b.txt"));
        std::fs::write(&a, "1\r\n2\r\n3\r\n").unwrap();
        std::fs::write(&b, "1\r\nX\r\n3\r\n4\r\n").unwrap();
        let mut t = TextCompare::default();
        t.set_paths(&a, &b);
        t.load();
        assert_eq!(t.hunks.len(), 2);
        t.apply(Action::ToRight(0));
        assert_eq!(t.hunks.len(), 1);
        t.apply(Action::ToLeft(0));
        assert!(t.hunks.is_empty());
        t.left.save().unwrap();
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "1\r\n2\r\n3\r\n4\r\n");
    }
}
