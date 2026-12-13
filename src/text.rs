//! 文本对比：左右两栏并排，每处差异旁边有复制箭头；左侧缩略条，底部逐行对照。

use crate::theme::*;
use eframe::egui::{self, Color32, CornerRadius, Pos2, Rect, Sense, Stroke, TextFormat, pos2, text::LayoutJob, vec2};
use similar::{Algorithm, DiffTag, capture_diff_slices_deadline};
use std::collections::HashMap;
use std::ops::Range;
use std::path::Path;
use std::time::{Duration, Instant, SystemTime};

const ROW_H: f32 = 22.0;
/// 每栏最左边放复制箭头的那一列。
const ARROW_W: f32 = 24.0;
const NUM_W: f32 = 46.0;
const GUTTER: f32 = 16.0;
/// 卡片头部：路径栏 + 文件信息行。
const HEADER_H: f32 = 72.0;
/// 最左边缩略条的宽度和它与卡片的间距。
const STRIP_W: f32 = 12.0;
const STRIP_GAP: f32 = 8.0;
/// 底部逐行对照。
const DETAIL_H: f32 = 60.0;
const STATUS_H: f32 = 34.0;

#[derive(Default)]
struct Side {
    path: String,
    /// 路径框里正在编辑的文字，按回车才生效。
    edit: String,
    lines: Vec<String>,
    eol: &'static str,
    trailing_nl: bool,
    bom: bool,
    /// 文件不是合法 UTF-8，显示时有替换字符，不允许保存。
    lossy: bool,
    dirty: bool,
    size: u64,
    mtime: Option<SystemTime>,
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
        self.read_meta();
        Ok(())
    }

    fn read_meta(&mut self) {
        let meta = std::fs::metadata(&self.path).ok();
        self.size = meta.as_ref().map_or(0, |m| m.len());
        self.mtime = meta.and_then(|m| m.modified().ok());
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
        self.read_meta();
        Ok(())
    }

    fn file_name(&self) -> String {
        Path::new(&self.path).file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
    }

    /// 文件信息行：修改时间、大小、编码、换行符。
    fn info(&self) -> Vec<String> {
        let mut v = Vec::new();
        if let Some(t) = self.mtime {
            let dt: chrono::DateTime<chrono::Local> = t.into();
            v.push(dt.format("%Y-%m-%d %H:%M:%S").to_string());
        }
        v.push(format!("{} bytes", group_digits(self.size)));
        v.push(if self.lossy { "Non-UTF-8" } else if self.bom { "UTF-8 BOM" } else { "UTF-8" }.to_string());
        v.push(if self.eol == "\r\n" { "CRLF" } else { "LF" }.to_string());
        v
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Equal,
    Delete,
    Insert,
    Replace,
}

/// 显示的范围：全部、只看差异、只看相同。
#[derive(Clone, Copy, PartialEq, Default)]
enum Mode {
    #[default]
    All,
    Diffs,
    Same,
}

struct Row {
    left: Option<usize>,
    right: Option<usize>,
    kind: Kind,
    /// 这一行属于哪块差异。
    hunk: Option<usize>,
    /// 大于 0 表示这是一条折叠线，代表被藏起来的这么多行。
    fold: usize,
}

struct Hunk {
    old: Range<usize>,
    new: Range<usize>,
    kind: Kind,
    /// 这块差异在 rows 里占的行。被折叠时指向那条折叠线。
    rows: Range<usize>,
    shown: bool,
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
    /// 当前选中的差异块。
    current: Option<usize>,
    /// 当前光标所在的行（rows 下标），底部逐行对照显示这一行。
    cursor: Option<usize>,
    /// 下一帧要滚动到的行。
    scroll_to: Option<usize>,
    mode: Mode,
    /// 对比超时，结果可能不是最精确的。
    timed_out: bool,
    load_time: Duration,
    /// 上一帧滚动区域显示的范围（按行算），给缩略条画视窗框。
    view: (f32, f32),
}

impl TextCompare {
    pub fn set_paths(&mut self, a: &Path, b: &Path) {
        self.left.path = a.display().to_string();
        self.right.path = b.display().to_string();
    }

    pub fn title(&self) -> Option<String> {
        let n = self.right.file_name();
        let n = if n.is_empty() { self.left.file_name() } else { n };
        (!n.is_empty()).then_some(n)
    }

    pub fn load(&mut self) {
        let t0 = Instant::now();
        self.left.edit = self.left.path.clone();
        self.right.edit = self.right.path.clone();
        self.loaded = false;
        self.message = None;
        if self.left.path.is_empty() || self.right.path.is_empty() {
            return;
        }
        if let Err(e) = self.left.load().and_then(|_| self.right.load()) {
            self.message = Some(e);
            return;
        }
        if self.left.lossy || self.right.lossy {
            self.message = Some("A file is not UTF-8: view only, saving is disabled".into());
        }
        self.loaded = true;
        self.current = None;
        self.cursor = None;
        self.recompute();
        self.goto(0);
        self.load_time = t0.elapsed();
    }

    /// 重新对比。每行先换成一个数字编号再比，比直接比字符串快很多；最多算 2 秒。
    fn recompute(&mut self) {
        self.rows.clear();
        self.hunks.clear();
        let mut ids: HashMap<&str, u32> = HashMap::new();
        let mut a = Vec::with_capacity(self.left.lines.len());
        let mut b = Vec::with_capacity(self.right.lines.len());
        for (lines, out) in [(&self.left.lines, &mut a), (&self.right.lines, &mut b)] {
            for l in lines {
                let n = ids.len() as u32;
                out.push(*ids.entry(l.as_str()).or_insert(n));
            }
        }
        drop(ids);
        let deadline = Instant::now() + Duration::from_secs(2);
        let ops = capture_diff_slices_deadline(Algorithm::Myers, &a, &b, Some(deadline));
        self.timed_out = Instant::now() > deadline;

        for op in ops {
            let (tag, old, new) = op.as_tag_tuple();
            let kind = match tag {
                DiffTag::Equal => Kind::Equal,
                DiffTag::Delete => Kind::Delete,
                DiffTag::Insert => Kind::Insert,
                DiffTag::Replace => Kind::Replace,
            };
            let n = old.len().max(new.len());
            let shown = match self.mode {
                Mode::All => true,
                Mode::Diffs => kind != Kind::Equal,
                Mode::Same => kind == Kind::Equal,
            };
            if !shown {
                // 不显示的行合成一条折叠线
                match self.rows.last_mut() {
                    Some(r) if r.fold > 0 => r.fold += n,
                    _ => self.rows.push(Row { left: None, right: None, kind, hunk: None, fold: n }),
                }
                if kind != Kind::Equal {
                    let at = self.rows.len() - 1;
                    self.hunks.push(Hunk { old, new, kind, rows: at..at + 1, shown: false });
                }
                continue;
            }
            let start = self.rows.len();
            let hunk = (kind != Kind::Equal).then_some(self.hunks.len());
            for i in 0..n {
                let l = (i < old.len()).then(|| old.start + i);
                let r = (i < new.len()).then(|| new.start + i);
                self.rows.push(Row { left: l, right: r, kind, hunk, fold: 0 });
            }
            if hunk.is_some() {
                self.hunks.push(Hunk { old, new, kind, rows: start..self.rows.len(), shown: true });
            }
        }
        if let Some(c) = self.current {
            self.current = if self.hunks.is_empty() { None } else { Some(c.min(self.hunks.len() - 1)) };
        }
        self.cursor = self.cursor.filter(|&c| c < self.rows.len());
    }

    /// 选中第 h 块差异并滚动过去。
    fn goto(&mut self, h: usize) {
        if let Some(hk) = self.hunks.get(h) {
            self.current = Some(h);
            self.cursor = Some(hk.rows.start);
            self.scroll_to = Some(hk.rows.start);
        }
    }

    fn apply(&mut self, action: Action) {
        match action {
            Action::ToRight(h) => {
                let Hunk { old, new, .. } = &self.hunks[h];
                let src: Vec<String> = self.left.lines[old.clone()].to_vec();
                self.right.lines.splice(new.clone(), src);
                self.right.dirty = true;
            }
            Action::ToLeft(h) => {
                let Hunk { old, new, .. } = &self.hunks[h];
                let src: Vec<String> = self.right.lines[new.clone()].to_vec();
                self.left.lines.splice(old.clone(), src);
                self.left.dirty = true;
            }
        }
        self.recompute();
    }

    fn save_side(&mut self, left: bool) {
        let side = if left { &mut self.left } else { &mut self.right };
        if side.dirty && !side.lossy {
            if let Err(e) = side.save() {
                self.message = Some(e);
            }
        }
    }

    fn set_mode(&mut self, m: Mode) {
        if self.mode != m {
            self.mode = m;
            self.cursor = None;
            self.recompute();
            if let Some(c) = self.current {
                self.goto(c);
            }
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui) {
        self.toolbar(ui);
        ui.add_space(6.0);
        let full = ui.available_rect_before_wrap();
        let status = Rect::from_min_max(pos2(full.min.x, full.max.y - STATUS_H), full.max);
        let detail = Rect::from_min_max(pos2(full.min.x, status.min.y - DETAIL_H), pos2(full.max.x, status.min.y));
        let panes = Rect::from_min_max(full.min, pos2(full.max.x, detail.min.y - 8.0));
        ui.allocate_rect(full, Sense::hover());
        self.handle_drop(ui, panes);
        self.panes(ui, panes);
        self.detail(ui, detail);
        self.status_bar(ui, status);
    }

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        let n = self.hunks.len();
        let cur = self.current;
        let prev = match cur {
            Some(c) if c > 0 => Some(c - 1),
            None if n > 0 => Some(0),
            _ => None,
        };
        let next = match cur {
            Some(c) if c + 1 < n => Some(c + 1),
            None if n > 0 => Some(0),
            _ => None,
        };
        ui.horizontal(|ui| {
            for (m, icon, label) in [(Mode::All, Icon::Text, "All"), (Mode::Diffs, Icon::Filter, "Diffs"), (Mode::Same, Icon::Equal, "Same")] {
                if tool_button(ui, icon, label, self.mode == m, self.loaded).clicked() {
                    self.set_mode(m);
                }
            }
            separator(ui);
            if tool_button(ui, Icon::Up, "Prev", false, prev.is_some()).clicked() {
                self.goto(prev.unwrap());
            }
            if tool_button(ui, Icon::Down, "Next", false, next.is_some()).clicked() {
                self.goto(next.unwrap());
            }
            let counter = match (self.loaded, n, cur) {
                (false, ..) => String::new(),
                (true, 0, _) => "Identical".into(),
                (true, n, Some(c)) => format!("{} / {n}", c + 1),
                (true, n, None) => format!("{n} diffs"),
            };
            ui.add_space(4.0);
            ui.colored_label(MUTED(), counter);
            ui.add_space(4.0);
            separator(ui);
            if tool_button(ui, Icon::ToRight, "Copy Right", false, cur.is_some()).clicked() {
                self.apply(Action::ToRight(cur.unwrap()));
            }
            if tool_button(ui, Icon::ToLeft, "Copy Left", false, cur.is_some()).clicked() {
                self.apply(Action::ToLeft(cur.unwrap()));
            }
            separator(ui);
            if tool_button(ui, Icon::Swap, "Swap", false, true).clicked() {
                std::mem::swap(&mut self.left, &mut self.right);
                self.recompute();
            }
            if tool_button(ui, Icon::Refresh, "Reload", false, true).clicked() {
                self.load();
            }
        });
    }

    /// 把文件拖进窗口：拖两个就左右各一个；拖一个就看落在哪一边。
    fn handle_drop(&mut self, ui: &egui::Ui, panes: Rect) {
        let (files, pos) = ui.input(|i| (i.raw.dropped_files.clone(), i.pointer.latest_pos()));
        let paths: Vec<_> = files.into_iter().map(|f| f.path().to_path_buf()).collect();
        match paths.as_slice() {
            [a, b, ..] => self.set_paths(a, b),
            [a] => {
                // 看松开鼠标时在哪一边；拿不到位置时先填空着的一边
                let left = match drop_cursor(ui.ctx()) {
                    Some(p) => p.x < panes.center().x,
                    None if self.left.path.is_empty() => true,
                    None if self.right.path.is_empty() => false,
                    None => pos.is_none_or(|p| p.x < panes.center().x),
                };
                let s = a.display().to_string();
                if left { self.left.path = s } else { self.right.path = s }
            }
            [] => return,
        }
        self.load();
    }

    fn panes(&mut self, ui: &mut egui::Ui, panes: Rect) {
        let cards = Rect::from_min_max(pos2(panes.min.x + STRIP_W + STRIP_GAP, panes.min.y), panes.max);
        let half = (cards.width() - GUTTER) / 2.0;
        let lcard = Rect::from_min_size(cards.min, vec2(half, cards.height()));
        let rcard = Rect::from_min_size(pos2(lcard.max.x + GUTTER, cards.min.y), vec2(half, cards.height()));
        let p = ui.painter().clone();
        card(&p, lcard);
        card(&p, rcard);
        if ui.input(|i| !i.raw.hovered_files.is_empty()) {
            for r in [lcard, rcard] {
                p.rect_stroke(r, CornerRadius::same(10), Stroke::new(2.0, ACCENT()), egui::StrokeKind::Inside);
            }
        }

        // 卡片头部：路径框 + 打开 + 保存，下面一行文件信息
        let mut reload = false;
        let mut pick = None;
        let mut save = None;
        for (card_r, left) in [(lcard, true), (rcard, false)] {
            let side = if left { &mut self.left } else { &mut self.right };
            let x0 = card_r.min.x + 10.0;
            let x1 = card_r.max.x - 10.0;
            let y0 = card_r.min.y + 10.0;
            let save_r = Rect::from_min_size(pos2(x1 - 28.0, y0), vec2(28.0, 28.0));
            let open_r = save_r.translate(vec2(-30.0, 0.0));
            let path_r = Rect::from_min_max(pos2(x0, y0), pos2(open_r.min.x - 6.0, y0 + 28.0));
            let edit = egui::TextEdit::singleline(&mut side.edit)
                .font(ui_font(12.5))
                .hint_text("Type a path and press Enter, or click the folder icon")
                .margin(vec2(8.0, 6.0));
            p.rect_filled(path_r, CornerRadius::same(6), BG());
            p.rect_stroke(path_r, CornerRadius::same(6), Stroke::new(1.0, BORDER()), egui::StrokeKind::Inside);
            let resp = ui.put(path_r, edit.frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(8, 6))));
            if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                side.path = side.edit.trim().trim_matches('"').to_string();
                reload = true;
            }
            if icon_button(ui, &p, open_r, Icon::Folder, FAINT(), true, ("open", left), "Open file").clicked() {
                pick = Some(left);
            }
            let can = side.dirty && !side.lossy;
            let tip = if side.lossy { "Not UTF-8, cannot save" } else if can { "Save this file" } else { "No changes" };
            let color = if can { ACCENT() } else { crate::theme::pick(Color32::from_rgb(0xC8, 0xD0, 0xDB), Color32::from_rgb(0x4A, 0x51, 0x5C)) };
            if icon_button(ui, &p, save_r, Icon::Save, color, can, ("save", left), tip).clicked() {
                save = Some(left);
            }
            // 文件信息行
            let y = y0 + 28.0 + 15.0;
            let mut x = x0 + 2.0;
            if !side.path.is_empty() && side.mtime.is_some() {
                for item in side.info() {
                    let r = p.text(pos2(x, y), egui::Align2::LEFT_CENTER, item, ui_font(12.0), MUTED());
                    x = r.max.x + 16.0;
                }
            }
            if side.dirty {
                p.text(pos2(x, y), egui::Align2::LEFT_CENTER, "Modified", ui_font(12.0), DIFF_FG());
            }
            p.hline(card_r.x_range(), card_r.min.y + HEADER_H, Stroke::new(1.0, LINE()));
        }
        if let Some(left) = save {
            self.save_side(left);
        }
        if let Some(left) = pick {
            if let Some(f) = rfd::FileDialog::new().pick_file() {
                let s = f.display().to_string();
                if left { self.left.path = s } else { self.right.path = s }
                reload = true;
            }
        }
        if reload {
            self.load();
        }

        let body_top = cards.min.y + HEADER_H + 1.0;
        let body = Rect::from_min_max(pos2(lcard.min.x + 1.0, body_top), pos2(rcard.max.x - 1.0, cards.max.y - 6.0));
        let strip = Rect::from_min_max(pos2(panes.min.x, body_top), pos2(panes.min.x + STRIP_W, cards.max.y - 6.0));
        if !self.loaded {
            for r in [lcard, rcard] {
                let c = pos2(r.center().x, body_top + 80.0);
                p.text(c, egui::Align2::CENTER_CENTER, "Choose files above, or drop files here", ui_font(13.5), FAINT());
            }
            return;
        }
        self.overview(ui, strip);
        if let Some(a) = self.diff_view(ui, body, half - 1.0) {
            self.apply(a);
        }
    }

    /// 最左边的缩略条：按位置标出每处差异，点一下跳过去。
    fn overview(&mut self, ui: &mut egui::Ui, strip: Rect) {
        let p = ui.painter();
        p.rect_filled(strip, CornerRadius::same(4), CARD());
        p.rect_stroke(strip, CornerRadius::same(4), Stroke::new(1.0, BORDER()), egui::StrokeKind::Inside);
        let total = self.rows.len().max(1) as f32;
        let inner = strip.shrink2(vec2(2.0, 3.0));
        let y_of = |row: f32| inner.min.y + inner.height() * row / total;
        for (h, hk) in self.hunks.iter().enumerate() {
            let color = match hk.kind {
                Kind::Delete => DEL_S(),
                Kind::Insert => INS_S(),
                _ => WORD_FG(),
            };
            let (a, b) = (y_of(hk.rows.start as f32), y_of(hk.rows.end as f32));
            let r = Rect::from_min_max(pos2(inner.min.x, a), pos2(inner.max.x, b.max(a + 2.0)));
            p.rect_filled(r, 0.0, if Some(h) == self.current { ACCENT() } else { color });
        }
        // 当前能看到的范围
        let (first, count) = self.view;
        if count > 0.0 {
            let r = Rect::from_min_max(pos2(strip.min.x, y_of(first)), pos2(strip.max.x, y_of(first + count).min(strip.max.y)));
            p.rect_stroke(r, CornerRadius::same(2), Stroke::new(1.5, MUTED()), egui::StrokeKind::Inside);
        }
        let resp = ui.interact(strip, ui.scope_id().with("overview"), Sense::click_and_drag()).on_hover_text("Click to jump here");
        // 文件很长时每处差异只有一两个像素高，很难点中：离鼠标 6 像素以内最近的那一处就算点中
        let near = |y: f32| {
            self.hunks
                .iter()
                .enumerate()
                .map(|(h, hk)| {
                    let (a, b) = (y_of(hk.rows.start as f32), y_of(hk.rows.end as f32).max(y_of(hk.rows.start as f32) + 2.0));
                    (h, if y < a { a - y } else if y > b { y - b } else { 0.0 })
                })
                .filter(|&(_, d)| d <= 6.0)
                .min_by(|x, y| x.1.total_cmp(&y.1))
                .map(|(h, _)| h)
        };
        if let Some(pos) = resp.hover_pos() {
            if !resp.dragged() && near(pos.y).is_some() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
        }
        if let Some(pos) = resp.interact_pointer_pos().filter(|_| resp.clicked() || resp.dragged()) {
            match near(pos.y).filter(|_| resp.clicked()) {
                Some(h) => self.goto(h),
                None => {
                    let row = (((pos.y - inner.min.y) / inner.height()).clamp(0.0, 1.0) * total) as usize;
                    // 让点中的位置落在可见区域中间
                    let half = (count / 2.0) as usize;
                    self.scroll_to = Some(row.saturating_sub(half) + 3);
                }
            }
        }
    }

    fn diff_view(&mut self, ui: &mut egui::Ui, body: Rect, half: f32) -> Option<Action> {
        let mut action = None;
        let mut clicked_row = None;
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(body));
        let mut area = egui::ScrollArea::vertical().auto_shrink(false);
        if let Some(r) = self.scroll_to.take() {
            // 目标行上面留几行上下文。
            area = area.vertical_scroll_offset(r.saturating_sub(3) as f32 * ROW_H);
        }
        let font = mono_font(13.0);
        child.spacing_mut().item_spacing.y = 0.0;
        let out = area.show_rows(&mut child, ROW_H, self.rows.len(), |ui, range| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let w = ui.available_width();
            let half = half.min((w - GUTTER) / 2.0);
            let mut base_y = None;
            for (idx, row) in self.rows[range.clone()].iter().enumerate() {
                let i = range.start + idx;
                let (rect, resp) = ui.allocate_exact_size(vec2(w, ROW_H), Sense::click());
                base_y.get_or_insert(rect.min.y - i as f32 * ROW_H);
                if row.fold > 0 {
                    paint_fold(ui, rect, row);
                    continue;
                }
                let lr = Rect::from_min_size(rect.min, vec2(half, ROW_H));
                let rr = Rect::from_min_size(pos2(rect.min.x + half + GUTTER, rect.min.y), vec2(half, ROW_H));
                if Some(i) == self.cursor {
                    for r in [lr, rr] {
                        ui.painter().rect_filled(r, 0.0, HOVER());
                    }
                }
                let (lj, rj) = self.row_jobs(row, &font);
                paint_line(ui, lr, row.kind, true, row.left, lj);
                paint_line(ui, rr, row.kind, false, row.right, rj);
                if row.hunk.is_some() && row.hunk == self.current {
                    for r in [lr, rr] {
                        ui.painter().rect_filled(Rect::from_min_size(r.min, vec2(3.0, ROW_H)), 0.0, ACCENT());
                    }
                }
                if resp.clicked() {
                    clicked_row = Some(i);
                }
                // 每处差异的第一行，两边各放一个复制箭头：左边 → 复制到右边，右边 ← 复制到左边
                if let Some(h) = row.hunk.filter(|&h| self.hunks[h].rows.start == i) {
                    let color = if Some(h) == self.current { ACCENT() } else { MUTED() };
                    let la = Rect::from_center_size(pos2(lr.min.x + ARROW_W / 2.0 + 1.0, lr.center().y), vec2(20.0, 20.0));
                    let ra = Rect::from_center_size(pos2(rr.min.x + ARROW_W / 2.0 + 1.0, rr.center().y), vec2(20.0, 20.0));
                    let p = ui.painter().clone();
                    if arrow_button(ui, &p, la, true, color, ("cpr", h), "Copy this block to the right").clicked() {
                        action = Some(Action::ToRight(h));
                    }
                    if arrow_button(ui, &p, ra, false, color, ("cpl", h), "Copy this block to the left").clicked() {
                        action = Some(Action::ToLeft(h));
                    }
                }
            }
            // 中缝：曲线把左右对应的差异块连起来
            if let Some(base) = base_y {
                let gx = ui.min_rect().min.x + half;
                let clip = Rect::from_x_y_ranges(gx..=gx + GUTTER, ui.clip_rect().y_range());
                let p = ui.painter().with_clip_rect(clip);
                for hk in &self.hunks {
                    if !hk.shown || hk.rows.end < range.start || hk.rows.start > range.end {
                        continue;
                    }
                    let y = |row: usize| base + row as f32 * ROW_H;
                    let (l0, l1) = (y(hk.rows.start), y(hk.rows.start + hk.old.len()));
                    let (r0, r1) = (y(hk.rows.start), y(hk.rows.start + hk.new.len()));
                    let (fill, stroke) = match hk.kind {
                        Kind::Delete => (DEL(), DEL_S()),
                        Kind::Insert => (INS(), INS_S()),
                        _ => (CHG(), CHG_S()),
                    };
                    connector(&p, gx, GUTTER, (l0, l1), (r0, r1), fill, stroke);
                }
            }
        });
        self.view = (out.state.clamped_offset().y / ROW_H, out.inner_rect.height() / ROW_H);
        if let Some(i) = clicked_row {
            self.cursor = Some(i);
            if let Some(h) = self.rows[i].hunk {
                self.current = Some(h);
            }
        }
        action
    }

    /// 底部逐行对照：把光标所在行的左右两个版本上下摆在一起。
    fn detail(&self, ui: &egui::Ui, rect: Rect) {
        let p = ui.painter();
        card(p, rect);
        let font = mono_font(13.0);
        let row = self.cursor.and_then(|c| self.rows.get(c)).filter(|r| r.fold == 0);
        let (lj, rj) = match row {
            Some(r) => self.row_jobs(r, &font),
            None => (LayoutJob::default(), LayoutJob::default()),
        };
        let line_h = (rect.height() - 8.0) / 2.0;
        for (k, (label, num, job)) in [("L", row.and_then(|r| r.left), lj), ("R", row.and_then(|r| r.right), rj)].into_iter().enumerate() {
            let r = Rect::from_min_size(pos2(rect.min.x, rect.min.y + 4.0 + k as f32 * line_h), vec2(rect.width(), line_h));
            let pc = p.with_clip_rect(r.shrink2(vec2(1.0, 0.0)));
            pc.text(pos2(r.min.x + 14.0, r.center().y), egui::Align2::LEFT_CENTER, label, ui_font(12.0), FAINT());
            let n = num.map(|n| (n + 1).to_string()).unwrap_or_default();
            pc.text(pos2(r.min.x + 30.0 + NUM_W - 10.0, r.center().y), egui::Align2::RIGHT_CENTER, n, mono_font(12.0), LINENO());
            let g = pc.layout_job(job);
            pc.galley(pos2(r.min.x + 30.0 + NUM_W + 4.0, r.center().y - g.size().y / 2.0), g, INK());
        }
        p.hline(rect.shrink2(vec2(10.0, 0.0)).x_range(), rect.min.y + 4.0 + line_h, Stroke::new(1.0, LINE()));
    }

    /// 生成左右两边这一行要画的文字。修改过的行再按词对比一次，把变化的词标红。
    fn row_jobs(&self, row: &Row, font: &egui::FontId) -> (LayoutJob, LayoutJob) {
        let l = row.left.map(|i| self.left.lines[i].as_str()).unwrap_or("");
        let r = row.right.map(|i| self.right.lines[i].as_str()).unwrap_or("");
        let mut lj = LayoutJob::default();
        let mut rj = LayoutJob::default();
        let plain = TextFormat { font_id: font.clone(), color: INK(), ..Default::default() };
        if row.kind == Kind::Replace && row.left.is_some() && row.right.is_some() {
            // 按“词”对比：连续的字母数字算一个词，其他字符各算一个，这样高亮不会太碎。
            let lt = tokens(l);
            let rt = tokens(r);
            let deadline = Instant::now() + Duration::from_millis(5);
            for op in capture_diff_slices_deadline(Algorithm::Myers, &lt, &rt, Some(deadline)) {
                let (tag, old, new) = op.as_tag_tuple();
                let fmt = if tag == DiffTag::Equal {
                    plain.clone()
                } else {
                    TextFormat { color: WORD_FG(), ..plain.clone() }
                };
                if !old.is_empty() {
                    lj.append(&expand_tabs(&lt[old].concat()), 0.0, fmt.clone());
                }
                if !new.is_empty() {
                    rj.append(&expand_tabs(&rt[new].concat()), 0.0, fmt);
                }
            }
        } else {
            lj.append(&expand_tabs(l), 0.0, plain.clone());
            rj.append(&expand_tabs(r), 0.0, plain);
        }
        (lj, rj)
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
        let total = if self.hunks.is_empty() { "Identical".to_string() } else { format!("{} difference section(s)", self.hunks.len()) };
        let r = p.text(pos2(x, y), egui::Align2::LEFT_CENTER, total, ui_font(12.0), INK2());
        x = r.max.x + 18.0;
        let count = |k: Kind| self.hunks.iter().filter(|h| h.kind == k).count();
        for (label, color, k) in [("Changed", CHG_S(), Kind::Replace), ("Deleted", DEL_S(), Kind::Delete), ("Added", INS_S(), Kind::Insert)] {
            p.rect_filled(Rect::from_center_size(pos2(x + 4.0, y), vec2(8.0, 8.0)), CornerRadius::same(2), color);
            let r = p.text(pos2(x + 14.0, y), egui::Align2::LEFT_CENTER, format!("{label} {}", count(k)), ui_font(12.0), MUTED());
            x = r.max.x + 18.0;
        }
        if self.timed_out {
            p.text(pos2(x, y), egui::Align2::LEFT_CENTER, "Large file: used a faster, less exact diff", ui_font(12.0), DIFF_FG());
        }
        let t = format!("Load time: {:.2} s", self.load_time.as_secs_f32());
        p.text(pos2(rect.max.x - 4.0, y), egui::Align2::RIGHT_CENTER, t, ui_font(12.0), MUTED());
    }
}

/// 实心的复制箭头，比线条图标醒目，一眼看出朝哪边。
fn arrow_button(ui: &egui::Ui, p: &egui::Painter, r: Rect, right: bool, color: Color32, id: impl std::hash::Hash + std::fmt::Debug, tip: &str) -> egui::Response {
    let resp = ui.interact(r, ui.scope_id().with(id), Sense::click()).on_hover_text(tip);
    let color = if resp.hovered() {
        p.rect_filled(r, CornerRadius::same(5), HOVER());
        ACCENT()
    } else {
        color
    };
    solid_arrow(p, r.center(), right, color);
    resp
}

/// 折叠线：横跨两栏，中间写藏了多少行。
fn paint_fold(ui: &egui::Ui, rect: Rect, row: &Row) {
    let p = ui.painter_at(rect);
    let y = rect.center().y;
    let label = if row.kind == Kind::Equal { format!("{} identical lines", row.fold) } else { format!("{} different lines", row.fold) };
    let g = p.layout_no_wrap(label, ui_font(11.5), FAINT());
    let c = rect.center().x;
    let gap = g.size().x / 2.0 + 10.0;
    p.hline(rect.min.x + 8.0..=c - gap, y, Stroke::new(1.0, BORDER()));
    p.hline(c + gap..=rect.max.x - 8.0, y, Stroke::new(1.0, BORDER()));
    p.galley(pos2(c - g.size().x / 2.0, y - g.size().y / 2.0), g, FAINT());
}

/// 把一行切成词：连续的英文字母/数字/下划线算一个词，其他每个字符单独算。
fn tokens(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = None;
    for (i, c) in s.char_indices() {
        let word = c.is_ascii_alphanumeric() || c == '_';
        match (word, start) {
            (true, None) => start = Some(i),
            (true, Some(_)) => {}
            (false, st) => {
                if let Some(st) = st {
                    out.push(&s[st..i]);
                    start = None;
                }
                out.push(&s[i..i + c.len_utf8()]);
            }
        }
    }
    if let Some(st) = start {
        out.push(&s[st..]);
    }
    out
}

fn expand_tabs(s: &str) -> String {
    s.replace('\t', "    ")
}

/// 画一侧的一行：底色、行号、文字。这一侧没有对应行时画斜线。最左边留出放箭头的一列。
fn paint_line(ui: &egui::Ui, rect: Rect, kind: Kind, left: bool, line: Option<usize>, job: LayoutJob) {
    let p = ui.painter_at(rect);
    let Some(i) = line else {
        if kind != Kind::Equal {
            hatch(&p, rect);
        }
        return;
    };
    let bg = match kind {
        Kind::Equal => Color32::TRANSPARENT,
        Kind::Replace => CHG(),
        Kind::Delete | Kind::Insert => {
            if left { DEL() } else { INS() }
        }
    };
    p.rect_filled(rect, 0.0, bg);
    let x = rect.min.x + ARROW_W;
    p.text(pos2(x + NUM_W - 10.0, rect.center().y), egui::Align2::RIGHT_CENTER, (i + 1).to_string(), mono_font(12.0), LINENO());
    let g = p.layout_job(job);
    p.galley(pos2(x + NUM_W + 4.0, rect.center().y - g.size().y / 2.0), g, INK());
}

/// 中缝里的连接带：左边 l0..l1 连到右边 r0..r1，上下两条 S 形曲线。
fn connector(p: &egui::Painter, x: f32, w: f32, l: (f32, f32), r: (f32, f32), fill: Color32, stroke: Color32) {
    const N: usize = 16;
    let curve = |a: f32, b: f32, t: f32| -> Pos2 {
        // 横向均匀，纵向用 smoothstep 从 a 平滑过渡到 b
        let s = t * t * (3.0 - 2.0 * t);
        pos2(x + w * t, a + (b - a) * s)
    };
    let top: Vec<Pos2> = (0..=N).map(|i| curve(l.0, r.0, i as f32 / N as f32)).collect();
    let bot: Vec<Pos2> = (0..=N).map(|i| curve(l.1, r.1, i as f32 / N as f32)).collect();
    let mut mesh = egui::Mesh::default();
    for i in 0..=N {
        mesh.colored_vertex(top[i], fill);
        mesh.colored_vertex(bot[i], fill);
    }
    for i in 0..N as u32 {
        let k = i * 2;
        mesh.add_triangle(k, k + 1, k + 2);
        mesh.add_triangle(k + 1, k + 3, k + 2);
    }
    p.add(mesh);
    p.line(top, Stroke::new(1.0, stroke));
    p.line(bot, Stroke::new(1.0, stroke));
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

    #[test]
    fn folds_hidden_lines() {
        let dir = std::env::temp_dir().join("diffy_fold");
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b) = (dir.join("a.txt"), dir.join("b.txt"));
        std::fs::write(&a, "1\n2\n3\n4\n5\n").unwrap();
        std::fs::write(&b, "1\n2\nX\n4\n5\n").unwrap();
        let mut t = TextCompare::default();
        t.set_paths(&a, &b);
        t.load();
        t.set_mode(Mode::Diffs);
        // 折叠线(2 行相同) + 差异行 + 折叠线(2 行相同)
        assert_eq!(t.rows.len(), 3);
        assert_eq!((t.rows[0].fold, t.rows[2].fold), (2, 2));
        t.set_mode(Mode::Same);
        // 2 行 + 折叠线(1 行不同) + 2 行
        assert_eq!(t.rows.len(), 5);
        assert_eq!(t.rows[2].fold, 1);
        assert_eq!(group_digits(17576), "17,576");
    }
}
