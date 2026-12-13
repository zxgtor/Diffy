//! 二进制对比：左右两栏十六进制视图，每行 16 字节，不同的字节标红。只看不改。
//!
//! 大文件不整个读进内存：画面上只读看得到的那几行；找差异在后台线程分块做，
//! 一块一块比，整块相同就跳过，所以几 GB 的文件也能打开。
//! 滚动是自己做的（按行号），不用 egui 的滚动区域，避免超大文件时像素坐标溢出。

use crate::theme::*;
use eframe::egui::{self, Color32, CornerRadius, Rect, Sense, Stroke, TextFormat, pos2, text::LayoutJob, vec2};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::ops::Range;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant, SystemTime};

const ROW_H: f32 = 22.0;
/// 每行字节数。
const BPR: u64 = 16;
const HEADER_H: f32 = 72.0;
const GUTTER: f32 = 20.0;
const STRIP_W: f32 = 12.0;
const STRIP_GAP: f32 = 8.0;
const STATUS_H: f32 = 34.0;
const SCROLL_W: f32 = 8.0;
/// 两段差异隔得不到这么多字节，就合成一段。
const MERGE_GAP: u64 = 8;
/// 最多记这么多段差异；再多就不记了（不同的字节数还是照数）。
const MAX_RANGES: usize = 1_000_000;
const CHUNK: usize = 1 << 20;

#[derive(Default)]
struct Side {
    path: String,
    /// 路径框里正在编辑的文字，按回车才生效。
    edit: String,
    size: u64,
    mtime: Option<SystemTime>,
    file: Option<File>,
    /// 缓存：从 off 开始读到的字节。
    off: u64,
    data: Vec<u8>,
}

impl Side {
    fn open(&mut self) -> Result<(), String> {
        let f = File::open(&self.path).map_err(|e| format!("{}: {e}", self.path))?;
        let md = f.metadata().map_err(|e| format!("{}: {e}", self.path))?;
        if md.is_dir() {
            return Err(format!("{} is a folder", self.path));
        }
        self.size = md.len();
        self.mtime = md.modified().ok();
        self.file = Some(f);
        self.off = 0;
        self.data.clear();
        Ok(())
    }

    /// 保证 [start, start+len) 在缓存里。多读前后各一屏，滚动时不用每帧都读。
    fn ensure(&mut self, start: u64, len: u64) {
        let want_end = (start + len).min(self.size);
        if start >= self.off && want_end <= self.off + self.data.len() as u64 {
            return;
        }
        let s = start.saturating_sub(len);
        let e = (start + 2 * len).min(self.size);
        self.off = s;
        self.data.clear();
        if let Some(f) = &mut self.file {
            if e > s && f.seek(SeekFrom::Start(s)).is_ok() {
                let _ = f.by_ref().take(e - s).read_to_end(&mut self.data);
            }
        }
    }

    fn byte(&self, pos: u64) -> Option<u8> {
        if pos < self.off || pos >= self.size {
            return None;
        }
        self.data.get((pos - self.off) as usize).copied()
    }

    fn info(&self) -> Vec<String> {
        let mut v = vec![format!("{} bytes", group_digits(self.size))];
        if let Some(t) = self.mtime {
            let dt: chrono::DateTime<chrono::Local> = t.into();
            v.insert(0, dt.format("%Y-%m-%d %H:%M:%S").to_string());
        }
        v
    }
}

#[derive(Default)]
struct ScanResult {
    ranges: Vec<Range<u64>>,
    diff_bytes: u64,
    /// 差异段太多，没记全。
    truncated: bool,
}

/// 后台找差异的进度和结果。
struct Scan {
    done: Arc<AtomicU64>,
    total: u64,
    cancel: Arc<AtomicBool>,
    rx: mpsc::Receiver<Result<ScanResult, String>>,
    started: Instant,
}

#[derive(Default)]
pub struct HexCompare {
    left: Side,
    right: Side,
    loaded: bool,
    message: Option<String>,
    /// 最上面一行的行号（可以带小数，滚轮滚动更顺）。
    top: f64,
    /// 上一帧能显示几行。
    rows_visible: usize,
    result: ScanResult,
    scanned: bool,
    current: Option<usize>,
    scan: Option<Scan>,
    elapsed: Option<Duration>,
}

impl HexCompare {
    pub fn set_paths(&mut self, a: &Path, b: &Path) {
        self.left.path = a.display().to_string();
        self.right.path = b.display().to_string();
    }

    pub fn title(&self) -> Option<String> {
        let name = |p: &str| Path::new(p).file_name().map(|s| s.to_string_lossy().into_owned());
        name(&self.right.path).or_else(|| name(&self.left.path))
    }

    pub fn load(&mut self) {
        self.stop();
        self.left.edit = self.left.path.clone();
        self.right.edit = self.right.path.clone();
        self.loaded = false;
        self.scanned = false;
        self.message = None;
        self.result = ScanResult::default();
        self.current = None;
        self.top = 0.0;
        self.elapsed = None;
        if self.left.path.is_empty() || self.right.path.is_empty() {
            return;
        }
        if let Err(e) = self.left.open().and_then(|_| self.right.open()) {
            self.message = Some(e);
            return;
        }
        self.loaded = true;
        let (a, b) = (self.left.path.clone(), self.right.path.clone());
        let done = Arc::new(AtomicU64::new(0));
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        let (d, c) = (done.clone(), cancel.clone());
        std::thread::spawn(move || {
            let _ = tx.send(scan(Path::new(&a), Path::new(&b), &d, &c).map_err(|e| e.to_string()));
        });
        let total = self.left.size.min(self.right.size).max(1);
        self.scan = Some(Scan { done, total, cancel, rx, started: Instant::now() });
    }

    fn stop(&mut self) {
        if let Some(s) = self.scan.take() {
            s.cancel.store(true, Ordering::Relaxed);
        }
    }

    fn poll(&mut self, ctx: &egui::Context) {
        let Some(s) = &self.scan else { return };
        match s.rx.try_recv() {
            Ok(r) => {
                self.elapsed = Some(s.started.elapsed());
                self.scan = None;
                match r {
                    Ok(r) => {
                        self.result = r;
                        self.scanned = true;
                        if self.current.is_none() && !self.result.ranges.is_empty() {
                            self.goto(0);
                        }
                    }
                    Err(e) => self.message = Some(e),
                }
            }
            Err(mpsc::TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(50)),
            Err(mpsc::TryRecvError::Disconnected) => {
                self.message = Some("Comparison failed".into());
                self.scan = None;
            }
        }
    }

    fn total_rows(&self) -> u64 {
        self.left.size.max(self.right.size).div_ceil(BPR).max(1)
    }

    fn max_top(&self) -> f64 {
        self.total_rows().saturating_sub(self.rows_visible as u64) as f64
    }

    /// 跳到第 i 段差异，上面留 3 行。
    fn goto(&mut self, i: usize) {
        if let Some(r) = self.result.ranges.get(i) {
            self.current = Some(i);
            self.top = ((r.start / BPR) as f64 - 3.0).clamp(0.0, self.max_top());
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui) {
        self.poll(ui.ctx());
        self.toolbar(ui);
        ui.add_space(6.0);
        let full = ui.available_rect_before_wrap();
        let status = Rect::from_min_max(pos2(full.min.x, full.max.y - STATUS_H), full.max);
        let panes = Rect::from_min_max(full.min, pos2(full.max.x, status.min.y));
        ui.allocate_rect(full, Sense::hover());
        self.panes(ui, panes);
        self.status_bar(ui, status);
    }

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        let n = self.result.ranges.len();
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
            if tool_button(ui, Icon::Up, "Prev", false, prev.is_some()).clicked() {
                self.goto(prev.unwrap());
            }
            if tool_button(ui, Icon::Down, "Next", false, next.is_some()).clicked() {
                self.goto(next.unwrap());
            }
            let counter = match (self.scanned, n, cur) {
                (false, ..) => String::new(),
                (true, 0, _) => "Identical".into(),
                (true, n, Some(c)) => format!("{} / {n}", c + 1),
                (true, n, None) => format!("{n} diffs"),
            };
            ui.add_space(4.0);
            ui.colored_label(MUTED(), counter);
            ui.add_space(4.0);
            separator(ui);
            if tool_button(ui, Icon::Swap, "Swap", false, true).clicked() {
                std::mem::swap(&mut self.left.path, &mut self.right.path);
                self.load();
            }
            if tool_button(ui, Icon::Refresh, "Reload", false, true).clicked() {
                self.load();
            }
        });
    }

    fn panes(&mut self, ui: &mut egui::Ui, panes: Rect) {
        let cards = Rect::from_min_max(pos2(panes.min.x + STRIP_W + STRIP_GAP, panes.min.y), panes.max);
        let half = (cards.width() - GUTTER) / 2.0;
        let lcard = Rect::from_min_size(cards.min, vec2(half, cards.height()));
        let rcard = Rect::from_min_size(pos2(lcard.max.x + GUTTER, cards.min.y), vec2(half, cards.height()));
        let p = ui.painter().clone();
        card(&p, lcard);
        card(&p, rcard);

        // 卡片头部：路径框 + 打开按钮，下面一行文件信息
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
                .hint_text("Type a file path and press Enter, or click the folder icon")
                .frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(8, 6)));
            let resp = ui.put(path_r, te);
            if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                side.path = side.edit.trim().trim_matches('"').to_string();
                reload = true;
            }
            if icon_button(ui, &p, open_r, Icon::Folder, FAINT(), true, ("hopen", left), "Open file").clicked() {
                pick = Some(left);
            }
            let y = y0 + 28.0 + 15.0;
            let mut x = x0 + 2.0;
            if side.file.is_some() {
                for item in side.info() {
                    x = p.text(pos2(x, y), egui::Align2::LEFT_CENTER, item, ui_font(12.0), MUTED()).max.x + 16.0;
                }
            }
            p.hline(card_r.x_range(), card_r.min.y + HEADER_H, Stroke::new(1.0, LINE()));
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

        let body_top = cards.min.y + HEADER_H + 6.0;
        let body_bot = cards.max.y - 6.0;
        if !self.loaded {
            for r in [lcard, rcard] {
                let h = "Choose files above";
                p.text(pos2(r.center().x, body_top + 80.0), egui::Align2::CENTER_CENTER, h, ui_font(13.5), FAINT());
            }
            return;
        }
        self.rows_visible = (((body_bot - body_top) / ROW_H).floor() as usize).max(1);
        let lbody = Rect::from_min_max(pos2(lcard.min.x + 1.0, body_top), pos2(lcard.max.x - 1.0, body_bot));
        let rbody = Rect::from_min_max(pos2(rcard.min.x + 1.0, body_top), pos2(rcard.max.x - SCROLL_W - 6.0, body_bot));
        let track = Rect::from_min_max(pos2(rcard.max.x - SCROLL_W - 3.0, body_top), pos2(rcard.max.x - 3.0, body_bot));
        let strip = Rect::from_min_max(pos2(panes.min.x, body_top), pos2(panes.min.x + STRIP_W, body_bot));
        let all = Rect::from_min_max(lbody.min, rbody.max);

        // 滚轮、翻页键
        if ui.rect_contains_pointer(all) {
            let dy = ui.input(|i| i.smooth_scroll_delta.y);
            self.top -= (dy / ROW_H) as f64;
        }
        if ui.memory(|m| m.focused().is_none()) {
            let page = self.rows_visible.saturating_sub(1).max(1) as f64;
            ui.input(|i| {
                if i.key_pressed(egui::Key::PageDown) {
                    self.top += page;
                }
                if i.key_pressed(egui::Key::PageUp) {
                    self.top -= page;
                }
                if i.key_pressed(egui::Key::ArrowDown) {
                    self.top += 1.0;
                }
                if i.key_pressed(egui::Key::ArrowUp) {
                    self.top -= 1.0;
                }
                if i.key_pressed(egui::Key::Home) {
                    self.top = 0.0;
                }
                if i.key_pressed(egui::Key::End) {
                    self.top = f64::MAX;
                }
            });
        }
        self.top = self.top.clamp(0.0, self.max_top());

        self.scrollbar(ui, track);
        self.overview(ui, strip);
        self.rows(ui, lbody, rbody);
    }

    /// 画看得到的那几行。
    fn rows(&mut self, ui: &mut egui::Ui, lbody: Rect, rbody: Rect) {
        let first = self.top.floor() as u64;
        let n = self.rows_visible as u64;
        let start = first * BPR;
        self.left.ensure(start, n * BPR);
        self.right.ensure(start, n * BPR);
        let font = mono_font(12.5);
        let wide = self.left.size.max(self.right.size) > u32::MAX as u64;
        let cur = self.current.and_then(|c| self.result.ranges.get(c)).cloned();
        let mut clicked = None;
        for i in 0..n {
            let row = first + i;
            if row >= self.total_rows() {
                break;
            }
            let off = row * BPR;
            let y = lbody.min.y + i as f32 * ROW_H;
            let lr = Rect::from_min_size(pos2(lbody.min.x, y), vec2(lbody.width(), ROW_H));
            let rr = Rect::from_min_size(pos2(rbody.min.x, y), vec2(rbody.width(), ROW_H));
            let bytes: Vec<(Option<u8>, Option<u8>)> = (0..BPR).map(|j| (self.left.byte(off + j), self.right.byte(off + j))).collect();
            let row_diff = bytes.iter().any(|(a, b)| a != b);
            let p = ui.painter();
            if row_diff {
                p.rect_filled(lr, 0.0, CHG());
                p.rect_filled(rr, 0.0, CHG());
            }
            if cur.as_ref().is_some_and(|r| r.start < off + BPR && r.end > off) {
                for r in [lr, rr] {
                    p.rect_filled(Rect::from_min_size(r.min, vec2(3.0, ROW_H)), 0.0, ACCENT());
                }
            }
            for (r, left) in [(lr, true), (rr, false)] {
                let job = row_job(off, &bytes, left, wide, &font);
                let pc = p.with_clip_rect(r);
                let g = pc.layout_job(job);
                pc.galley(pos2(r.min.x + 12.0, r.center().y - g.size().y / 2.0), g, INK());
            }
            let resp = ui.interact(Rect::from_min_max(lr.min, rr.max), ui.scope_id().with(("hrow", i)), Sense::click());
            if resp.clicked() {
                clicked = Some(off);
            }
        }
        // 点一行：选中这行所在的那段差异
        if let Some(off) = clicked {
            let rs = &self.result.ranges;
            let k = rs.partition_point(|r| r.end <= off);
            if rs.get(k).is_some_and(|r| r.start < off + BPR) {
                self.current = Some(k);
            }
        }
    }

    fn scrollbar(&mut self, ui: &mut egui::Ui, track: Rect) {
        let p = ui.painter();
        let total = self.total_rows() as f64;
        let vis = self.rows_visible as f64;
        if total <= vis {
            return;
        }
        let th = (track.height() as f64 * vis / total).max(24.0) as f32;
        let max_top = self.max_top().max(1.0);
        let ty = track.min.y + (track.height() - th) * (self.top / max_top) as f32;
        let thumb = Rect::from_min_size(pos2(track.min.x, ty), vec2(track.width(), th));
        let resp = ui.interact(track, ui.scope_id().with("hscroll"), Sense::click_and_drag());
        let col = if resp.hovered() || resp.dragged() { FAINT() } else { BORDER() };
        p.rect_filled(thumb, CornerRadius::same(4), col);
        if let Some(pos) = resp.interact_pointer_pos().filter(|_| resp.clicked() || resp.dragged()) {
            let frac = ((pos.y - track.min.y - th / 2.0) / (track.height() - th)).clamp(0.0, 1.0);
            self.top = (frac as f64 * self.max_top()).round();
        }
    }

    /// 最左边的缩略条：按位置标出每段差异，点一下跳过去。
    fn overview(&mut self, ui: &mut egui::Ui, strip: Rect) {
        let p = ui.painter();
        p.rect_filled(strip, CornerRadius::same(4), CARD());
        p.rect_stroke(strip, CornerRadius::same(4), Stroke::new(1.0, BORDER()), egui::StrokeKind::Inside);
        let inner = strip.shrink2(vec2(2.0, 3.0));
        let total = self.total_rows() as f64;
        let y_of = |row: f64| inner.min.y + (inner.height() as f64 * row / total) as f32;
        // 差异段可能很多：按像素合并，每个像素行最多画一次
        let mut last_px = f32::MIN;
        for (i, r) in self.result.ranges.iter().enumerate() {
            let (a, b) = (y_of((r.start / BPR) as f64), y_of(r.end.div_ceil(BPR) as f64));
            if b < last_px + 1.0 && Some(i) != self.current {
                continue;
            }
            last_px = b.max(a + 2.0);
            let col = if Some(i) == self.current { ACCENT() } else { WORD_FG() };
            p.rect_filled(Rect::from_min_max(pos2(inner.min.x, a), pos2(inner.max.x, last_px)), 0.0, col);
        }
        let vr = Rect::from_min_max(pos2(strip.min.x, y_of(self.top)), pos2(strip.max.x, y_of(self.top + self.rows_visible as f64).min(strip.max.y)));
        p.rect_stroke(vr, CornerRadius::same(2), Stroke::new(1.5, MUTED()), egui::StrokeKind::Inside);
        let resp = ui.interact(strip, ui.scope_id().with("hoverview"), Sense::click_and_drag()).on_hover_text("Click to jump here");
        if let Some(pos) = resp.interact_pointer_pos().filter(|_| resp.clicked() || resp.dragged()) {
            let row = ((pos.y - inner.min.y) / inner.height()).clamp(0.0, 1.0) as f64 * total;
            self.top = (row - self.rows_visible as f64 / 2.0).clamp(0.0, self.max_top()).floor();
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
        let text = if let Some(s) = &self.scan {
            let pct = s.done.load(Ordering::Relaxed) as f64 * 100.0 / s.total as f64;
            format!("Comparing… {pct:.0}%")
        } else if self.result.ranges.is_empty() {
            "Identical".to_string()
        } else {
            let more = if self.result.truncated { " (too many to list all)" } else { "" };
            format!(
                "{} difference section(s){more}, {} bytes differ",
                group_digits(self.result.ranges.len() as u64),
                group_digits(self.result.diff_bytes)
            )
        };
        x = p.text(pos2(x, y), egui::Align2::LEFT_CENTER, text, ui_font(12.0), INK2()).max.x + 18.0;
        let sizes = format!("Left {} bytes    Right {} bytes", group_digits(self.left.size), group_digits(self.right.size));
        p.text(pos2(x, y), egui::Align2::LEFT_CENTER, sizes, ui_font(12.0), MUTED());
        if let Some(e) = self.elapsed {
            let t = format!("Time: {:.2} s", e.as_secs_f32());
            p.text(pos2(rect.max.x - 4.0, y), egui::Align2::RIGHT_CENTER, t, ui_font(12.0), MUTED());
        }
    }
}

/// 一行的文字：偏移、16 个字节的十六进制、再是可见字符。和另一边不同的字节标红。
fn row_job(off: u64, bytes: &[(Option<u8>, Option<u8>)], left: bool, wide: bool, font: &egui::FontId) -> LayoutJob {
    let mut job = LayoutJob::default();
    let fmt = |color: Color32| TextFormat { font_id: font.clone(), color, ..Default::default() };
    let offset = if wide { format!("{off:012X}") } else { format!("{off:08X}") };
    job.append(&offset, 0.0, fmt(LINENO()));
    job.append("  ", 0.0, fmt(INK()));
    let mine = |&(a, b): &(Option<u8>, Option<u8>)| if left { (a, a != b) } else { (b, a != b) };
    for (j, pair) in bytes.iter().enumerate() {
        let (v, diff) = mine(pair);
        let s = v.map_or("  ".to_string(), |v| format!("{v:02X}"));
        job.append(&s, 0.0, fmt(if diff { WORD_FG() } else { INK() }));
        job.append(if j == 7 { "  " } else { " " }, 0.0, fmt(INK()));
    }
    job.append(" ", 0.0, fmt(INK()));
    for pair in bytes {
        let (v, diff) = mine(pair);
        let c = match v {
            Some(b) if (0x20..0x7F).contains(&b) => b as char,
            Some(_) => '.',
            None => ' ',
        };
        job.append(&c.to_string(), 0.0, fmt(if diff { WORD_FG() } else { MUTED() }));
    }
    job
}

/// 分块比较两个文件，记下差异段。整块相同的直接跳过。
fn scan(a: &Path, b: &Path, done: &AtomicU64, cancel: &AtomicBool) -> std::io::Result<ScanResult> {
    let mut fa = File::open(a)?;
    let mut fb = File::open(b)?;
    let (sa, sb) = (fa.metadata()?.len(), fb.metadata()?.len());
    let common = sa.min(sb);
    let mut ba = vec![0u8; CHUNK];
    let mut bb = vec![0u8; CHUNK];
    let mut res = ScanResult::default();
    let mut pos = 0u64;
    while pos < common {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let n = (common - pos).min(CHUNK as u64) as usize;
        fa.read_exact(&mut ba[..n])?;
        fb.read_exact(&mut bb[..n])?;
        if ba[..n] != bb[..n] {
            for i in 0..n {
                if ba[i] != bb[i] {
                    res.diff_bytes += 1;
                    let p = pos + i as u64;
                    push_range(&mut res, p..p + 1);
                }
            }
        }
        pos += n as u64;
        done.store(pos, Ordering::Relaxed);
    }
    if sa != sb {
        res.diff_bytes += sa.max(sb) - common;
        push_range(&mut res, common..sa.max(sb));
    }
    Ok(res)
}

fn push_range(res: &mut ScanResult, r: Range<u64>) {
    if let Some(last) = res.ranges.last_mut() {
        if r.start <= last.end + MERGE_GAP {
            last.end = last.end.max(r.end);
            return;
        }
    }
    if res.ranges.len() >= MAX_RANGES {
        res.truncated = true;
        return;
    }
    res.ranges.push(r);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_byte_differences() {
        let dir = std::env::temp_dir().join("diffy_hex");
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b) = (dir.join("a.bin"), dir.join("b.bin"));
        let mut x = vec![0u8; 3 * CHUNK + 100];
        let mut y = x.clone();
        y[10] = 1;
        y[12] = 1; // 离上一处很近，合成一段
        y[2 * CHUNK + 5] = 7;
        x.extend_from_slice(&[9, 9, 9]); // 左边多 3 个字节
        std::fs::write(&a, &x).unwrap();
        std::fs::write(&b, &y).unwrap();
        let r = scan(&a, &b, &AtomicU64::new(0), &AtomicBool::new(false)).unwrap();
        let n = y.len() as u64;
        assert_eq!(r.ranges, vec![10..13, 2 * CHUNK as u64 + 5..2 * CHUNK as u64 + 6, n..n + 3]);
        assert_eq!(r.diff_bytes, 2 + 1 + 3);
    }
}
