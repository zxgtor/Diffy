//! 文件夹对比：左右两张卡片的目录树，同名项对齐在同一行。
//!
//! 对比在后台线程做，界面不卡：
//! 1. 先扫两边目录，大小不同的文件直接算“不同”；
//! 2. 大小相同的文件，多线程分块读取比较，一发现不同就停。

use crate::theme::*;
use eframe::egui::{self, CornerRadius, Rect, Sense, Stroke, pos2, vec2};
use std::collections::{BTreeMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant, SystemTime};

const HEADER_H: f32 = 52.0;
const COLHEAD_H: f32 = 28.0;
const ROW_H: f32 = 26.0;
const GUTTER: f32 = 64.0;
const STATUS_H: f32 = 36.0;

#[derive(Clone, Copy, PartialEq)]
enum Status {
    OnlyLeft,
    OnlyRight,
    Same,
    Different,
}

#[derive(Clone, Copy)]
struct Meta {
    size: u64,
    modified: Option<SystemTime>,
}

struct Node {
    name: String,
    rel: PathBuf,
    is_dir: bool,
    left: Option<Meta>,
    right: Option<Meta>,
    status: Status,
    /// 需要比内容时，对应的任务编号。
    job: Option<usize>,
    children: Vec<Node>,
}

#[derive(Clone, Copy, PartialEq)]
enum Filter {
    All,
    Diff,
    Same,
}

#[derive(Clone, Copy, PartialEq)]
enum Dir {
    ToRight,
    ToLeft,
}

/// 后台对比的进度和结果。
struct Job {
    done: Arc<AtomicUsize>,
    total: Arc<AtomicUsize>,
    rx: mpsc::Receiver<Vec<Node>>,
    started: Instant,
}

pub struct FolderCompare {
    left: String,
    right: String,
    tree: Vec<Node>,
    compared: bool,
    expanded: HashSet<PathBuf>,
    selected: Option<PathBuf>,
    filter: Filter,
    message: Option<String>,
    /// 等待确认覆盖的复制（相对路径，方向）。
    confirm: Option<(PathBuf, Dir)>,
    job: Option<Job>,
    elapsed: Option<Duration>,
}

impl Default for FolderCompare {
    fn default() -> Self {
        Self {
            left: String::new(),
            right: String::new(),
            tree: Vec::new(),
            compared: false,
            expanded: HashSet::new(),
            selected: None,
            filter: Filter::All,
            message: None,
            confirm: None,
            job: None,
            elapsed: None,
        }
    }
}

struct RowRef<'a> {
    node: &'a Node,
    depth: usize,
}

impl FolderCompare {
    pub fn set_paths(&mut self, a: &Path, b: &Path) {
        self.left = a.display().to_string();
        self.right = b.display().to_string();
    }

    pub fn title(&self) -> Option<String> {
        let name = |s: &str| Path::new(s).file_name().map(|n| n.to_string_lossy().into_owned());
        match (name(&self.left), name(&self.right)) {
            (Some(a), Some(b)) if a == b => Some(a),
            (Some(a), Some(b)) => Some(format!("{a} ↔ {b}")),
            (a, b) => a.or(b),
        }
    }

    /// 开始后台对比。
    pub fn compare(&mut self) {
        self.message = None;
        let (l, r) = (PathBuf::from(&self.left), PathBuf::from(&self.right));
        for p in [&l, &r] {
            if !p.is_dir() {
                self.message = Some(format!("不是文件夹：{}", p.display()));
                return;
            }
        }
        let done = Arc::new(AtomicUsize::new(0));
        let total = Arc::new(AtomicUsize::new(0));
        let (tx, rx) = mpsc::channel();
        let (d, t) = (done.clone(), total.clone());
        std::thread::spawn(move || {
            let _ = tx.send(run_compare(&l, &r, &d, &t));
        });
        self.job = Some(Job { done, total, rx, started: Instant::now() });
    }

    /// 后台对比完成了就把结果拿过来。
    fn poll(&mut self, ctx: &egui::Context) {
        let Some(job) = &self.job else { return };
        match job.rx.try_recv() {
            Ok(tree) => {
                self.elapsed = Some(job.started.elapsed());
                self.tree = tree;
                self.compared = true;
                self.job = None;
            }
            Err(mpsc::TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(50)),
            Err(mpsc::TryRecvError::Disconnected) => {
                self.message = Some("对比出错了".into());
                self.job = None;
            }
        }
    }

    fn visible_rows(&self) -> Vec<RowRef<'_>> {
        fn walk<'a>(nodes: &'a [Node], depth: usize, me: &FolderCompare, out: &mut Vec<RowRef<'a>>) {
            for n in nodes {
                let show = match me.filter {
                    Filter::All => true,
                    Filter::Diff => n.status != Status::Same,
                    Filter::Same => n.status == Status::Same || (n.is_dir && has_same(n)),
                };
                if !show {
                    continue;
                }
                out.push(RowRef { node: n, depth });
                if n.is_dir && me.expanded.contains(&n.rel) {
                    walk(&n.children, depth + 1, me, out);
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.tree, 0, self, &mut out);
        out
    }

    fn find(&self, rel: &Path) -> Option<&Node> {
        let mut nodes = &self.tree;
        let mut found = None;
        for comp in rel.components() {
            let name = comp.as_os_str().to_string_lossy();
            let n = nodes.iter().find(|n| n.name == name)?;
            nodes = &n.children;
            found = Some(n);
        }
        found
    }

    fn request_copy(&mut self, rel: PathBuf, dir: Dir) {
        let Some(node) = self.find(&rel) else { return };
        let (src, dst) = match dir {
            Dir::ToRight => (node.left, node.right),
            Dir::ToLeft => (node.right, node.left),
        };
        if src.is_none() {
            return;
        }
        if dst.is_some() {
            self.confirm = Some((rel, dir));
        } else {
            self.do_copy(&rel, dir);
        }
    }

    fn do_copy(&mut self, rel: &Path, dir: Dir) {
        let (from, to) = match dir {
            Dir::ToRight => (Path::new(&self.left).join(rel), Path::new(&self.right).join(rel)),
            Dir::ToLeft => (Path::new(&self.right).join(rel), Path::new(&self.left).join(rel)),
        };
        match copy_any(&from, &to) {
            Ok(()) => self.compare(),
            Err(e) => self.message = Some(format!("复制失败：{e}")),
        }
    }

    fn open_pair(&self, rel: &Path) -> (PathBuf, PathBuf) {
        (Path::new(&self.left).join(rel), Path::new(&self.right).join(rel))
    }

    /// 返回 Some((左文件, 右文件)) 表示要打开文本对比。
    pub fn ui(&mut self, ui: &mut egui::Ui) -> Option<(PathBuf, PathBuf)> {
        self.poll(ui.ctx());
        let mut open = None;
        self.toolbar(ui, &mut open);
        ui.add_space(6.0);
        let full = ui.available_rect_before_wrap();
        let panes = Rect::from_min_max(full.min, pos2(full.max.x, full.max.y - STATUS_H));
        let status = Rect::from_min_max(pos2(full.min.x, panes.max.y), full.max);
        ui.allocate_rect(full, Sense::hover());
        self.handle_drop(ui, panes);
        self.panes(ui, panes, &mut open);
        self.status_bar(ui, status);
        self.confirm_dialog(ui);
        open
    }

    fn toolbar(&mut self, ui: &mut egui::Ui, open: &mut Option<(PathBuf, PathBuf)>) {
        ui.horizontal(|ui| {
            for (f, label) in [(Filter::All, "全部"), (Filter::Diff, "只看差异"), (Filter::Same, "只看相同")] {
                let k = if self.filter == f { Btn::Primary } else { Btn::Normal };
                if button(ui, None, label, k, true).clicked() {
                    self.filter = f;
                }
            }
            separator(ui);
            if self.expanded.is_empty() {
                if button(ui, Some(Icon::Expand), "全部展开", Btn::Normal, self.compared).clicked() {
                    fn all(nodes: &[Node], set: &mut HashSet<PathBuf>) {
                        for n in nodes.iter().filter(|n| n.is_dir) {
                            set.insert(n.rel.clone());
                            all(&n.children, set);
                        }
                    }
                    all(&self.tree, &mut self.expanded);
                }
            } else if button(ui, Some(Icon::Collapse), "全部折叠", Btn::Normal, true).clicked() {
                self.expanded.clear();
            }
            separator(ui);
            let sel = self.selected.as_deref().and_then(|r| self.find(r));
            let can_open = sel.is_some_and(|n| !n.is_dir && n.left.is_some() && n.right.is_some());
            let can_r = sel.is_some_and(|n| n.left.is_some() && n.status != Status::Same);
            let can_l = sel.is_some_and(|n| n.right.is_some() && n.status != Status::Same);
            if button(ui, Some(Icon::Text), "对比内容", Btn::Normal, can_open).clicked() {
                *open = Some(self.open_pair(self.selected.as_ref().unwrap()));
            }
            if button(ui, Some(Icon::ToRight), "复制到右边", Btn::Normal, can_r).clicked() {
                self.request_copy(self.selected.clone().unwrap(), Dir::ToRight);
            }
            if button(ui, Some(Icon::ToLeft), "复制到左边", Btn::Normal, can_l).clicked() {
                self.request_copy(self.selected.clone().unwrap(), Dir::ToLeft);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let ready = !self.left.is_empty() && !self.right.is_empty() && self.job.is_none();
                if button(ui, Some(Icon::Refresh), "刷新", Btn::Ghost, ready).clicked() {
                    self.compare();
                }
            });
        });
    }

    fn handle_drop(&mut self, ui: &egui::Ui, panes: Rect) {
        let (files, pos) = ui.input(|i| (i.raw.dropped_files.clone(), i.pointer.latest_pos()));
        let paths: Vec<_> = files.into_iter().map(|f| f.path().to_path_buf()).collect();
        match paths.as_slice() {
            [a, b, ..] => self.set_paths(a, b),
            [a] => {
                let s = a.display().to_string();
                if pos.is_none_or(|p| p.x < panes.center().x) { self.left = s } else { self.right = s }
            }
            [] => return,
        }
        if !self.left.is_empty() && !self.right.is_empty() {
            self.compare();
        }
    }

    fn panes(&mut self, ui: &mut egui::Ui, panes: Rect, open: &mut Option<(PathBuf, PathBuf)>) {
        let half = (panes.width() - GUTTER) / 2.0;
        let lcard = Rect::from_min_size(panes.min, vec2(half, panes.height()));
        let rcard = Rect::from_min_size(pos2(lcard.max.x + GUTTER, panes.min.y), vec2(half, panes.height()));
        let p = ui.painter().clone();
        card(&p, lcard);
        card(&p, rcard);
        if ui.input(|i| !i.raw.hovered_files.is_empty()) {
            for r in [lcard, rcard] {
                p.rect_stroke(r, CornerRadius::same(10), Stroke::new(2.0, ACCENT), egui::StrokeKind::Inside);
            }
        }
        let mut pick = None;
        for (card_r, left) in [(lcard, true), (rcard, false)] {
            let path = if left { &self.left } else { &self.right };
            let name = Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let head = Rect::from_min_size(card_r.min, vec2(card_r.width(), HEADER_H));
            if pane_header(ui, head, left, &name, None, path, if left { "flh" } else { "frh" }).clicked() {
                pick = Some(left);
            }
            // 列标题
            let ch = Rect::from_min_size(pos2(card_r.min.x, head.max.y), vec2(card_r.width(), COLHEAD_H));
            paint_cols(&p, ch, 14.0, "名称", "大小", "修改时间", FAINT, ui_font(12.0));
            p.hline(ch.x_range(), ch.max.y, Stroke::new(1.0, LINE));
        }
        if let Some(left) = pick {
            if let Some(f) = rfd::FileDialog::new().pick_folder() {
                let s = f.display().to_string();
                if left { self.left = s } else { self.right = s }
                if !self.left.is_empty() && !self.right.is_empty() {
                    self.compare();
                }
            }
        }

        let body_top = panes.min.y + HEADER_H + COLHEAD_H + 1.0;
        let body = Rect::from_min_max(pos2(lcard.min.x + 1.0, body_top), pos2(rcard.max.x - 1.0, panes.max.y - 6.0));
        let hint = if self.job.is_some() {
            Some("正在对比…".to_string())
        } else if !self.compared {
            Some("点上方标题选择文件夹，或把文件夹拖到这里".to_string())
        } else {
            None
        };
        if let Some(h) = hint {
            for r in [lcard, rcard] {
                p.text(pos2(r.center().x, body_top + 80.0), egui::Align2::CENTER_CENTER, &h, ui_font(13.5), FAINT);
            }
            return;
        }
        self.tree_view(ui, body, half - 1.0, open);
    }

    fn tree_view(&mut self, ui: &mut egui::Ui, body: Rect, half: f32, open: &mut Option<(PathBuf, PathBuf)>) {
        let mut toggle = None;
        let mut click = None;
        let mut dbl = None;
        let mut copy = None;
        {
            let rows = self.visible_rows();
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(body));
            child.spacing_mut().item_spacing.y = 0.0;
            egui::ScrollArea::vertical().auto_shrink(false).show_rows(&mut child, ROW_H, rows.len(), |ui, range| {
                ui.spacing_mut().item_spacing.y = 0.0;
                let w = ui.available_width();
                let half = half.min((w - GUTTER) / 2.0);
                for row in &rows[range] {
                    let n = row.node;
                    let (rect, resp) = ui.allocate_exact_size(vec2(w, ROW_H), Sense::click());
                    let p = ui.painter();
                    let lr = Rect::from_min_size(rect.min, vec2(half, ROW_H));
                    let rr = Rect::from_min_size(pos2(rect.min.x + half + GUTTER, rect.min.y), vec2(half, ROW_H));
                    let selected = self.selected.as_deref() == Some(n.rel.as_path());
                    if selected {
                        p.rect_filled(lr, 0.0, ACCENT_SOFT);
                        p.rect_filled(rr, 0.0, ACCENT_SOFT);
                    } else if resp.hovered() {
                        p.rect_filled(lr, 0.0, HOVER);
                        p.rect_filled(rr, 0.0, HOVER);
                    }
                    let fg = match n.status {
                        Status::Different => DIFF_FG,
                        Status::OnlyLeft | Status::OnlyRight => ORPHAN_FG,
                        Status::Same => SAME_FG,
                    };
                    for (r, meta) in [(lr, n.left), (rr, n.right)] {
                        let Some(m) = meta else { continue };
                        let pp = ui.painter_at(r);
                        let indent = 12.0 + row.depth as f32 * 18.0;
                        let x = r.min.x + indent;
                        let cy = r.center().y;
                        if n.is_dir {
                            let open = self.expanded.contains(&n.rel);
                            chevron(&pp, pos2(x + 5.0, cy), open, fg);
                        }
                        let ir = Rect::from_min_size(pos2(x + 14.0, cy - 7.5), vec2(15.0, 15.0));
                        let icol = if n.is_dir { FOLDER } else if n.status == Status::Same { FAINT } else { fg };
                        paint_icon(&pp, ir, if n.is_dir { Icon::Folder } else { Icon::File }, icol);
                        let size = if n.is_dir { String::new() } else { human_size(m.size) };
                        let time = m.modified.map(fmt_time).unwrap_or_default();
                        paint_cols(&pp, r, indent + 34.0, &n.name, &size, &time, fg, ui_font(13.0));
                    }
                    // 中缝标签
                    let gc = pos2(rect.min.x + half + GUTTER / 2.0, rect.center().y);
                    let pill_r = Rect::from_center_size(gc, vec2(44.0, 18.0));
                    match n.status {
                        Status::Different => pill(p, gc, "不同", DIFF_SOFT, DIFF_FG),
                        Status::OnlyLeft => pill(p, gc, "→", ACCENT_SOFT, ORPHAN_FG),
                        Status::OnlyRight => pill(p, gc, "←", ACCENT_SOFT, ORPHAN_FG),
                        Status::Same => {}
                    }
                    if n.status != Status::Same {
                        let presp = ui.interact(pill_r, ui.scope_id().with(("pill", &n.rel)), Sense::click());
                        let tip = match n.status {
                            Status::OnlyLeft => "复制到右边",
                            Status::OnlyRight => "复制到左边",
                            _ if n.is_dir => "内容不同",
                            _ => "点开对比内容",
                        };
                        if presp.on_hover_text(tip).clicked() {
                            match n.status {
                                Status::OnlyLeft => copy = Some((n.rel.clone(), Dir::ToRight)),
                                Status::OnlyRight => copy = Some((n.rel.clone(), Dir::ToLeft)),
                                _ if !n.is_dir => dbl = Some(n.rel.clone()),
                                _ => {}
                            }
                        }
                    }
                    if resp.clicked() {
                        click = Some(n.rel.clone());
                        if n.is_dir {
                            toggle = Some(n.rel.clone());
                        }
                    }
                    if resp.double_clicked() && !n.is_dir && n.left.is_some() && n.right.is_some() {
                        dbl = Some(n.rel.clone());
                    }
                }
            });
        }
        if let Some(rel) = click {
            self.selected = Some(rel);
        }
        if let Some(rel) = toggle {
            if !self.expanded.remove(&rel) {
                self.expanded.insert(rel);
            }
        }
        if let Some(rel) = dbl {
            *open = Some(self.open_pair(&rel));
        }
        if let Some((rel, d)) = copy {
            self.request_copy(rel, d);
        }
    }

    fn status_bar(&self, ui: &egui::Ui, rect: Rect) {
        let p = ui.painter();
        let y = rect.center().y;
        let x = rect.min.x + 4.0;
        if let Some(msg) = &self.message {
            p.text(pos2(x, y), egui::Align2::LEFT_CENTER, msg, ui_font(12.5), DIFF_FG);
            return;
        }
        if let Some(job) = &self.job {
            let (d, t) = (job.done.load(Ordering::Relaxed), job.total.load(Ordering::Relaxed));
            let text = if t == 0 { "正在扫描文件夹…".to_string() } else { format!("正在比较内容 {d} / {t}") };
            p.text(pos2(x, y), egui::Align2::LEFT_CENTER, text, ui_font(12.0), MUTED);
            return;
        }
        if !self.compared {
            return;
        }
        let (mut d, mut o, mut s) = (0, 0, 0);
        count(&self.tree, &mut d, &mut o, &mut s);
        let mut x = x;
        for (text, col) in [
            (format!("共 {} 个文件", d + o + s), MUTED),
            (format!("不同 {d}"), DIFF_FG),
            (format!("只在一边 {o}"), ORPHAN_FG),
            (format!("相同 {s}"), MUTED),
        ] {
            x = p.text(pos2(x, y), egui::Align2::LEFT_CENTER, text, ui_font(12.0), col).max.x + 18.0;
        }
        if let Some(e) = self.elapsed {
            let t = format!("用时 {:.2} 秒", e.as_secs_f32());
            p.text(pos2(rect.max.x - 4.0, y), egui::Align2::RIGHT_CENTER, t, ui_font(12.0), MUTED);
        }
    }

    fn confirm_dialog(&mut self, ui: &mut egui::Ui) {
        let Some((rel, dir)) = self.confirm.clone() else { return };
        let side = if dir == Dir::ToRight { "右边" } else { "左边" };
        let mut answer = None;
        egui::Modal::new(egui::Id::unique("diffy_confirm_copy")).show(ui.ctx(), |ui| {
            ui.set_width(360.0);
            ui.label(egui::RichText::new("覆盖文件").font(bold_font(15.0)));
            ui.add_space(6.0);
            ui.label(format!("会用另一边的内容覆盖{side}的“{}”。", rel.display()));
            ui.add_space(12.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if button(ui, None, "覆盖", Btn::Primary, true).clicked() {
                    answer = Some(true);
                }
                if button(ui, None, "取消", Btn::Normal, true).clicked() {
                    answer = Some(false);
                }
            });
        });
        match answer {
            Some(true) => {
                self.confirm = None;
                self.do_copy(&rel, dir);
            }
            Some(false) => self.confirm = None,
            None => {}
        }
    }
}

/// 一栏里画三列：名称（从 name_x 开始）、大小（右对齐）、修改时间（右对齐）。
fn paint_cols(p: &egui::Painter, r: Rect, name_x: f32, name: &str, size: &str, time: &str, color: egui::Color32, font: egui::FontId) {
    let time_right = r.max.x - 12.0;
    let size_right = time_right - 140.0;
    let y = r.center().y;
    let clip = Rect::from_min_max(r.min, pos2(size_right - 70.0, r.max.y));
    p.with_clip_rect(clip.intersect(p.clip_rect()))
        .text(pos2(r.min.x + name_x, y), egui::Align2::LEFT_CENTER, name, font.clone(), color);
    p.text(pos2(size_right, y), egui::Align2::RIGHT_CENTER, size, font.clone(), color);
    p.text(pos2(time_right, y), egui::Align2::RIGHT_CENTER, time, font, color);
}

/// 文件夹前面的小三角：展开时朝下，折叠时朝右。
fn chevron(p: &egui::Painter, c: egui::Pos2, open: bool, color: egui::Color32) {
    let pts = if open {
        vec![pos2(c.x - 3.5, c.y - 2.0), pos2(c.x + 3.5, c.y - 2.0), pos2(c.x, c.y + 2.5)]
    } else {
        vec![pos2(c.x - 2.0, c.y - 3.5), pos2(c.x - 2.0, c.y + 3.5), pos2(c.x + 2.5, c.y)]
    };
    p.add(egui::Shape::convex_polygon(pts, color, Stroke::NONE));
}

fn has_same(n: &Node) -> bool {
    n.children.iter().any(|c| c.status == Status::Same || (c.is_dir && has_same(c)))
}

/// 只数文件：不同、只在一边、相同。
fn count(nodes: &[Node], d: &mut usize, o: &mut usize, s: &mut usize) {
    for n in nodes {
        if n.is_dir {
            count(&n.children, d, o, s);
        } else {
            match n.status {
                Status::Different => *d += 1,
                Status::OnlyLeft | Status::OnlyRight => *o += 1,
                Status::Same => *s += 1,
            }
        }
    }
}

// ---------------------------------------------------------------- 后台对比

fn run_compare(l: &Path, r: &Path, done: &AtomicUsize, total: &AtomicUsize) -> Vec<Node> {
    let mut jobs = Vec::new();
    let mut tree = build(Some(l), Some(r), Path::new(""), &mut jobs);
    total.store(jobs.len().max(1), Ordering::Relaxed);
    let results = compare_parallel(&jobs, done);
    finish(&mut tree, &results);
    tree
}

/// 读出 dir 下的条目：(是文件, 名字) -> 元信息。文件夹排在前面。
fn read_entries(dir: Option<&Path>) -> BTreeMap<(bool, String), Meta> {
    let mut out = BTreeMap::new();
    let Some(dir) = dir else { return out };
    let Ok(rd) = std::fs::read_dir(dir) else { return out };
    for e in rd.flatten() {
        let Ok(md) = e.metadata() else { continue };
        let name = e.file_name().to_string_lossy().into_owned();
        out.insert((!md.is_dir(), name), Meta { size: md.len(), modified: md.modified().ok() });
    }
    out
}

/// 扫描目录树。大小相同的文件对放进 jobs 等着比内容，其他的直接定结果。
fn build(l: Option<&Path>, r: Option<&Path>, rel: &Path, jobs: &mut Vec<(PathBuf, PathBuf)>) -> Vec<Node> {
    let le = read_entries(l);
    let re = read_entries(r);
    let mut keys: Vec<&(bool, String)> = le.keys().chain(re.keys()).collect();
    keys.sort_by(|a, b| (a.0, a.1.to_lowercase()).cmp(&(b.0, b.1.to_lowercase())));
    keys.dedup();
    keys.into_iter()
        .map(|key| {
            let (is_file, name) = key;
            let is_dir = !is_file;
            let lm = le.get(key).copied();
            let rm = re.get(key).copied();
            let child_rel = rel.join(name);
            let lp = l.filter(|_| lm.is_some()).map(|p| p.join(name));
            let rp = r.filter(|_| rm.is_some()).map(|p| p.join(name));
            let children = if is_dir { build(lp.as_deref(), rp.as_deref(), &child_rel, jobs) } else { Vec::new() };
            let mut job = None;
            let status = match (lm, rm) {
                (Some(_), None) => Status::OnlyLeft,
                (None, Some(_)) => Status::OnlyRight,
                _ if is_dir => Status::Same, // 等子项结果出来再算
                (Some(a), Some(b)) if a.size != b.size => Status::Different,
                _ => {
                    job = Some(jobs.len());
                    jobs.push((lp.clone().unwrap(), rp.clone().unwrap()));
                    Status::Same
                }
            };
            Node { name: name.clone(), rel: child_rel, is_dir, left: lm, right: rm, status, job, children }
        })
        .collect()
}

/// 多线程比较文件内容。每个线程从共享计数器领任务。
fn compare_parallel(jobs: &[(PathBuf, PathBuf)], done: &AtomicUsize) -> Vec<bool> {
    let results: Vec<std::sync::atomic::AtomicBool> = jobs.iter().map(|_| Default::default()).collect();
    let next = AtomicUsize::new(0);
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(2, 16);
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                let mut buf_a = vec![0u8; 256 * 1024];
                let mut buf_b = vec![0u8; 256 * 1024];
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some((a, b)) = jobs.get(i) else { break };
                    let same = same_content(a, b, &mut buf_a, &mut buf_b).unwrap_or(false);
                    results[i].store(same, Ordering::Relaxed);
                    done.fetch_add(1, Ordering::Relaxed);
                }
            });
        }
    });
    results.into_iter().map(|b| b.into_inner()).collect()
}

/// 分块读两个文件逐块比较，一发现不同马上返回。
fn same_content(a: &Path, b: &Path, buf_a: &mut [u8], buf_b: &mut [u8]) -> std::io::Result<bool> {
    let mut fa = std::fs::File::open(a)?;
    let mut fb = std::fs::File::open(b)?;
    loop {
        let na = read_full(&mut fa, buf_a)?;
        let nb = read_full(&mut fb, buf_b)?;
        if na != nb || buf_a[..na] != buf_b[..nb] {
            return Ok(false);
        }
        if na == 0 {
            return Ok(true);
        }
    }
}

fn read_full(f: &mut std::fs::File, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match f.read(&mut buf[n..])? {
            0 => break,
            k => n += k,
        }
    }
    Ok(n)
}

/// 填入内容比较结果，再从下往上算出每个文件夹的状态。
fn finish(nodes: &mut [Node], results: &[bool]) {
    for n in nodes {
        if let Some(j) = n.job {
            n.status = if results[j] { Status::Same } else { Status::Different };
        }
        if n.is_dir {
            finish(&mut n.children, results);
            if n.left.is_some() && n.right.is_some() {
                let all_same = n.children.iter().all(|c| c.status == Status::Same);
                n.status = if all_same { Status::Same } else { Status::Different };
            }
        }
    }
}

/// 复制文件或整个文件夹。
fn copy_any(from: &Path, to: &Path) -> std::io::Result<()> {
    if from.is_dir() {
        std::fs::create_dir_all(to)?;
        for e in std::fs::read_dir(from)? {
            let e = e?;
            copy_any(&e.path(), &to.join(e.file_name()))?;
        }
        Ok(())
    } else {
        if let Some(p) = to.parent() {
            std::fs::create_dir_all(p)?;
        }
        std::fs::copy(from, to).map(|_| ())
    }
}

fn human_size(n: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut v = n as f64;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 { format!("{n} B") } else { format!("{v:.1} {}", UNITS[u]) }
}

fn fmt_time(t: SystemTime) -> String {
    let dt: chrono::DateTime<chrono::Local> = t.into();
    dt.format("%Y-%m-%d %H:%M").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_differences() {
        let root = std::env::temp_dir().join("diffy_folder_test");
        let _ = std::fs::remove_dir_all(&root);
        let (l, r) = (root.join("l"), root.join("r"));
        for d in [&l, &r] {
            std::fs::create_dir_all(d.join("sub")).unwrap();
            std::fs::write(d.join("same.txt"), "x").unwrap();
        }
        std::fs::write(l.join("sub/a.txt"), "aaa").unwrap();
        std::fs::write(r.join("sub/a.txt"), "aab").unwrap(); // 大小相同、内容不同
        std::fs::write(l.join("only.txt"), "1").unwrap();
        let (d, t) = (AtomicUsize::new(0), AtomicUsize::new(0));
        let tree = run_compare(&l, &r, &d, &t);
        let get = |name: &str| tree.iter().find(|n| n.name == name).unwrap();
        assert!(get("same.txt").status == Status::Same);
        assert!(get("only.txt").status == Status::OnlyLeft);
        assert!(get("sub").status == Status::Different);
        assert!(get("sub").children[0].status == Status::Different);
    }
}

/// 测速：DIFFY_A、DIFFY_B 设成两个文件夹后运行
/// `cargo test --release speed -- --ignored --nocapture`
#[test]
#[ignore]
fn speed() {
    let a = std::env::var("DIFFY_A").expect("set DIFFY_A");
    let b = std::env::var("DIFFY_B").expect("set DIFFY_B");
    let (d, t) = (AtomicUsize::new(0), AtomicUsize::new(0));
    let start = Instant::now();
    let tree = run_compare(Path::new(&a), Path::new(&b), &d, &t);
    let (mut df, mut o, mut s) = (0, 0, 0);
    count(&tree, &mut df, &mut o, &mut s);
    println!("files={} diff={df} orphan={o} same={s} content_compared={} time={:.2}s", df + o + s, d.into_inner(), start.elapsed().as_secs_f32());
}
