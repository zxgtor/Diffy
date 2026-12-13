//! 文件夹对比：左右两栏的目录树，同名项对齐在同一行。
//!
//! 做法参照常见对比工具：
//! 1. 打开时只列出文件夹（一层一层，展开时才读下一层），只做“快速比较”：
//!    看大小和修改时间，不读文件内容，所以大文件夹也能马上显示。
//! 2. 用户选中文件或文件夹，点“Compare Contents”才逐字节比较内容（后台多线程，发现不同就停）。
//!    没选中时比较整个文件夹。结果显示在中间一栏：= 内容相同，≠ 内容不同。

use crate::theme::*;
use eframe::egui::{self, Color32, CornerRadius, Rect, Sense, Stroke, pos2, vec2};
use std::collections::{BTreeMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant, SystemTime};

const HEADER_H: f32 = 48.0;
const COLHEAD_H: f32 = 28.0;
const ROW_H: f32 = 26.0;
const GUTTER: f32 = 64.0;
const STATUS_H: f32 = 36.0;
/// 修改时间相差不超过这么多秒算相同（有些文件系统只精确到 2 秒）。
const TIME_TOLERANCE: u64 = 2;

/// 行的颜色：蓝 = 只在这一边有，红 = 这一边较新（或不同），灰 = 两边相同，黑 = 较旧的一边或还没比较。
#[allow(non_snake_case)]
fn RED() -> Color32 {
    pick(Color32::from_rgb(0xD3, 0x2F, 0x2F), Color32::from_rgb(0xFF, 0x6B, 0x6B))
}
#[allow(non_snake_case)]
fn BLUE() -> Color32 {
    pick(Color32::from_rgb(0x25, 0x63, 0xEB), Color32::from_rgb(0x6E, 0xA0, 0xFF))
}
#[allow(non_snake_case)]
fn BLUE_SOFT() -> Color32 {
    pick(Color32::from_rgb(0xE4, 0xEC, 0xFD), Color32::from_rgb(0x22, 0x31, 0x4F))
}
#[allow(non_snake_case)]
fn GRAY() -> Color32 {
    pick(Color32::from_rgb(0x9A, 0xA4, 0xB2), Color32::from_rgb(0x6B, 0x75, 0x84))
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Status {
    OnlyLeft,
    OnlyRight,
    Same,
    /// 大小不同，或内容比较后不同。
    Different,
    /// 大小相同但左边的修改时间更新。
    LeftNewer,
    RightNewer,
    /// 文件夹还没展开或没比较完，不知道里面是否相同。
    Unknown,
}

impl Status {
    fn is_diff(self) -> bool {
        !matches!(self, Status::Same | Status::Unknown)
    }

    fn swapped(self) -> Self {
        match self {
            Status::OnlyLeft => Status::OnlyRight,
            Status::OnlyRight => Status::OnlyLeft,
            Status::LeftNewer => Status::RightNewer,
            Status::RightNewer => Status::LeftNewer,
            s => s,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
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
    /// 内容比较的结果：Some(true) 相同，Some(false) 不同，None 还没比。
    content: Option<bool>,
    /// 后台比较内容时对应的任务编号。
    job: Option<usize>,
    children: Vec<Node>,
    /// 文件夹的下一层已经读过了。
    loaded: bool,
}

#[derive(Clone, Copy, PartialEq, Default)]
enum Filter {
    #[default]
    All,
    Diff,
    Same,
}

#[derive(Clone, Copy, PartialEq)]
enum Dir {
    ToRight,
    ToLeft,
}

/// 后台任务：扫描整个目录树，或比较内容。
#[derive(Clone, Copy, PartialEq)]
enum Work {
    /// 扫描全部子文件夹（只看大小和时间），完成后全部展开。
    ScanAll,
    Contents,
}

enum Done {
    /// 整棵树。
    Root(Vec<Node>),
    /// 某一项（文件或文件夹）比较后的新结果。
    Node(Node),
}

struct Job {
    work: Work,
    done: Arc<AtomicUsize>,
    total: Arc<AtomicUsize>,
    cancel: Arc<AtomicBool>,
    rx: mpsc::Receiver<Done>,
    started: Instant,
}

#[derive(Default)]
pub struct FolderCompare {
    left: String,
    right: String,
    /// 路径框里正在编辑的文字，按回车才生效。
    left_edit: String,
    right_edit: String,
    tree: Vec<Node>,
    /// 两边文件夹已经打开、列出来了。
    opened: bool,
    expanded: HashSet<PathBuf>,
    selected: Option<PathBuf>,
    filter: Filter,
    message: Option<String>,
    /// 等待确认覆盖的复制（相对路径，方向）。
    confirm: Option<(PathBuf, Dir)>,
    job: Option<Job>,
    elapsed: Option<Duration>,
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

    fn roots(&self) -> (PathBuf, PathBuf) {
        (PathBuf::from(&self.left), PathBuf::from(&self.right))
    }

    /// 打开两边文件夹：只列出第一层（和已经展开的文件夹），只做快速比较。
    /// 之前比较过内容的结果，文件没变就保留。
    pub fn open(&mut self) {
        self.stop();
        self.message = None;
        self.left_edit = self.left.clone();
        self.right_edit = self.right.clone();
        self.opened = false;
        if self.left.is_empty() || self.right.is_empty() {
            self.tree.clear();
            return;
        }
        let (l, r) = self.roots();
        for p in [&l, &r] {
            if !p.is_dir() {
                self.message = Some(format!("Not a folder: {}", p.display()));
                self.tree.clear();
                return;
            }
        }
        let old = std::mem::take(&mut self.tree);
        let never = AtomicBool::new(false);
        self.tree = scan(Some(&l), Some(&r), Path::new(""), false, None, &never, &AtomicUsize::new(0));
        self.opened = true;
        self.load_expanded();
        merge_old(&mut self.tree, &old);
        refresh_dirs(&mut self.tree);
    }

    /// 已展开但还没读过的文件夹，读出下一层。
    fn load_expanded(&mut self) {
        fn walk(nodes: &mut [Node], l: &Path, r: &Path, exp: &HashSet<PathBuf>) -> bool {
            let mut changed = false;
            let never = AtomicBool::new(false);
            for n in nodes.iter_mut().filter(|n| n.is_dir && exp.contains(&n.rel)) {
                if !n.loaded {
                    let lp = n.left.map(|_| l.join(&n.rel));
                    let rp = n.right.map(|_| r.join(&n.rel));
                    n.children = scan(lp.as_deref(), rp.as_deref(), &n.rel, false, None, &never, &AtomicUsize::new(0));
                    n.loaded = true;
                    changed = true;
                }
                changed |= walk(&mut n.children, l, r, exp);
            }
            changed
        }
        let (l, r) = self.roots();
        if walk(&mut self.tree, &l, &r, &self.expanded) {
            refresh_dirs(&mut self.tree);
        }
    }

    /// 开始后台任务。target 为 None 表示整个文件夹。
    fn start(&mut self, work: Work, target: Option<PathBuf>) {
        self.stop();
        self.message = None;
        let (l, r) = self.roots();
        let target = target.and_then(|rel| self.find(&rel).map(|n| (rel, n.is_dir)));
        let done = Arc::new(AtomicUsize::new(0));
        let total = Arc::new(AtomicUsize::new(0));
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        let (d, t, c) = (done.clone(), total.clone(), cancel.clone());
        std::thread::spawn(move || {
            let _ = tx.send(run_job(&l, &r, target, work == Work::Contents, &d, &t, &c));
        });
        self.job = Some(Job { work, done, total, cancel, rx, started: Instant::now() });
    }

    fn stop(&mut self) {
        if let Some(job) = self.job.take() {
            job.cancel.store(true, Ordering::Relaxed);
        }
    }

    /// 后台任务完成了就把结果拿过来。
    fn poll(&mut self, ctx: &egui::Context) {
        let Some(job) = &self.job else { return };
        match job.rx.try_recv() {
            Ok(result) => {
                let work = job.work;
                self.elapsed = Some(job.started.elapsed());
                self.job = None;
                match result {
                    Done::Root(tree) => {
                        let old = std::mem::replace(&mut self.tree, tree);
                        if work == Work::ScanAll {
                            merge_old(&mut self.tree, &old);
                            all_dirs(&self.tree, &mut self.expanded);
                        }
                    }
                    Done::Node(n) => {
                        if let Some(slot) = self.find_mut(&n.rel.clone()) {
                            *slot = n;
                        }
                    }
                }
                refresh_dirs(&mut self.tree);
            }
            Err(mpsc::TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(50)),
            Err(mpsc::TryRecvError::Disconnected) => {
                self.message = Some("Comparison failed".into());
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
                    Filter::Same => n.status == Status::Same || (n.is_dir && (n.status == Status::Unknown || has_same(n))),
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

    fn find_mut(&mut self, rel: &Path) -> Option<&mut Node> {
        let mut nodes = &mut self.tree;
        let mut comps = rel.components().peekable();
        while let Some(comp) = comps.next() {
            let name = comp.as_os_str().to_string_lossy();
            let n = nodes.iter_mut().find(|n| n.name == name)?;
            if comps.peek().is_none() {
                return Some(n);
            }
            nodes = &mut n.children;
        }
        None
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
        let (l, r) = self.roots();
        let (from, to) = match dir {
            Dir::ToRight => (l.join(rel), r.join(rel)),
            Dir::ToLeft => (r.join(rel), l.join(rel)),
        };
        match copy_any(&from, &to) {
            Ok(()) => {
                // 重新列出文件夹，再比较刚复制的这一项，确认两边一样了
                self.open();
                self.start(Work::Contents, Some(rel.to_path_buf()));
            }
            Err(e) => self.message = Some(format!("Copy failed: {e}")),
        }
    }

    fn swap(&mut self) {
        fn walk(nodes: &mut [Node]) {
            for n in nodes {
                std::mem::swap(&mut n.left, &mut n.right);
                n.status = n.status.swapped();
                walk(&mut n.children);
            }
        }
        self.stop();
        std::mem::swap(&mut self.left, &mut self.right);
        std::mem::swap(&mut self.left_edit, &mut self.right_edit);
        walk(&mut self.tree);
    }

    fn open_pair(&self, rel: &Path) -> (PathBuf, PathBuf) {
        let (l, r) = self.roots();
        (l.join(rel), r.join(rel))
    }

    /// 返回 Some((左文件, 右文件)) 表示要打开文本对比。
    pub fn ui(&mut self, ui: &mut egui::Ui) -> Option<(PathBuf, PathBuf)> {
        self.poll(ui.ctx());
        self.load_expanded();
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
        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.selected = None;
        }
        open
    }

    fn toolbar(&mut self, ui: &mut egui::Ui, open: &mut Option<(PathBuf, PathBuf)>) {
        let busy = self.job.is_some();
        ui.horizontal(|ui| {
            for (f, icon, label) in [(Filter::All, Icon::Text, "All"), (Filter::Diff, Icon::Filter, "Diffs"), (Filter::Same, Icon::Equal, "Same")] {
                if tool_button(ui, icon, label, self.filter == f, true).clicked() {
                    self.filter = f;
                }
            }
            separator(ui);
            if self.expanded.is_empty() {
                let r = tool_button(ui, Icon::Expand, "Expand All", false, self.opened && !busy)
                    .on_hover_text("Scan all subfolders (sizes and dates only) and expand them");
                if r.clicked() {
                    self.start(Work::ScanAll, None);
                }
            } else if tool_button(ui, Icon::Collapse, "Collapse All", false, true).clicked() {
                self.expanded.clear();
            }
            separator(ui);
            let tip = if self.selected.is_some() {
                "Compare the contents of the selected item byte by byte"
            } else {
                "Nothing selected: compare the contents of everything byte by byte"
            };
            if tool_button(ui, Icon::Compare, "Compare Contents", false, self.opened && !busy).on_hover_text(tip).clicked() {
                self.start(Work::Contents, self.selected.clone());
            }
            if tool_button(ui, Icon::Close, "Stop", false, busy).clicked() {
                self.stop();
            }
            separator(ui);
            let sel = self.selected.as_deref().and_then(|r| self.find(r));
            let can_open = sel.is_some_and(|n| !n.is_dir && n.left.is_some() && n.right.is_some());
            let can_r = !busy && sel.is_some_and(|n| n.left.is_some() && n.status != Status::Same);
            let can_l = !busy && sel.is_some_and(|n| n.right.is_some() && n.status != Status::Same);
            if tool_button(ui, Icon::Text, "Open", false, can_open).on_hover_text("Open the selected file in a text compare").clicked() {
                *open = Some(self.open_pair(self.selected.as_ref().unwrap()));
            }
            if tool_button(ui, Icon::ToRight, "Copy Right", false, can_r).clicked() {
                self.request_copy(self.selected.clone().unwrap(), Dir::ToRight);
            }
            if tool_button(ui, Icon::ToLeft, "Copy Left", false, can_l).clicked() {
                self.request_copy(self.selected.clone().unwrap(), Dir::ToLeft);
            }
            separator(ui);
            if tool_button(ui, Icon::Swap, "Swap", false, self.opened).clicked() {
                self.swap();
            }
            let ready = !self.left.is_empty() && !self.right.is_empty();
            if tool_button(ui, Icon::Refresh, "Refresh", false, ready).clicked() {
                self.open();
            }
        });
    }

    fn handle_drop(&mut self, ui: &egui::Ui, panes: Rect) {
        let (files, pos) = ui.input(|i| (i.raw.dropped_files.clone(), i.pointer.latest_pos()));
        let paths: Vec<_> = files.into_iter().map(|f| f.path().to_path_buf()).collect();
        match paths.as_slice() {
            [a, b, ..] => self.set_paths(a, b),
            [a] => {
                let s = a.display().to_string();
                // 看松开鼠标时在哪一边；拿不到位置时先填空着的一边
                let left = match drop_cursor(ui.ctx()) {
                    Some(p) => p.x < panes.center().x,
                    None if self.left.is_empty() => true,
                    None if self.right.is_empty() => false,
                    None => pos.is_none_or(|p| p.x < panes.center().x),
                };
                if left { self.left = s } else { self.right = s }
            }
            [] => return,
        }
        self.expanded.clear();
        self.selected = None;
        self.tree.clear();
        self.open();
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
                p.rect_stroke(r, CornerRadius::same(10), Stroke::new(2.0, ACCENT()), egui::StrokeKind::Inside);
            }
        }
        // 卡片头部：路径框 + 选择文件夹按钮；下面是列标题
        let mut reload = false;
        let mut pick = None;
        for (card_r, left) in [(lcard, true), (rcard, false)] {
            let edit = if left { &mut self.left_edit } else { &mut self.right_edit };
            let x0 = card_r.min.x + 10.0;
            let y0 = card_r.min.y + 10.0;
            let open_r = Rect::from_min_size(pos2(card_r.max.x - 38.0, y0), vec2(28.0, 28.0));
            let path_r = Rect::from_min_max(pos2(x0, y0), pos2(open_r.min.x - 6.0, y0 + 28.0));
            p.rect_filled(path_r, CornerRadius::same(6), BG());
            p.rect_stroke(path_r, CornerRadius::same(6), Stroke::new(1.0, BORDER()), egui::StrokeKind::Inside);
            let te = egui::TextEdit::singleline(edit)
                .font(ui_font(12.5))
                .hint_text("Type a folder path and press Enter, or click the folder icon")
                .frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(8, 6)));
            let resp = ui.put(path_r, te);
            if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                let v = edit.trim().trim_matches('"').to_string();
                if left { self.left = v } else { self.right = v }
                reload = true;
            }
            if icon_button(ui, &p, open_r, Icon::Folder, FAINT(), true, ("fopen", left), "Choose folder").clicked() {
                pick = Some(left);
            }
            p.hline(card_r.x_range(), card_r.min.y + HEADER_H, Stroke::new(1.0, LINE()));
            let ch = Rect::from_min_size(pos2(card_r.min.x, card_r.min.y + HEADER_H), vec2(card_r.width(), COLHEAD_H));
            paint_cols(&p, ch, 14.0, "Name", "Size", "Modified", FAINT(), ui_font(12.0));
            p.hline(ch.x_range(), ch.max.y, Stroke::new(1.0, LINE()));
        }
        if let Some(left) = pick {
            if let Some(f) = rfd::FileDialog::new().pick_folder() {
                let s = f.display().to_string();
                if left { self.left = s } else { self.right = s }
                reload = true;
            }
        }
        if reload {
            self.expanded.clear();
            self.selected = None;
            self.tree.clear();
            self.open();
        }

        let body_top = panes.min.y + HEADER_H + COLHEAD_H + 1.0;
        let body = Rect::from_min_max(pos2(lcard.min.x + 1.0, body_top), pos2(rcard.max.x - 1.0, panes.max.y - 6.0));
        if !self.opened {
            for r in [lcard, rcard] {
                let h = "Choose folders above, or drop folders here";
                p.text(pos2(r.center().x, body_top + 80.0), egui::Align2::CENTER_CENTER, h, ui_font(13.5), FAINT());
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
        let mut deselect = false;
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
                        p.rect_filled(lr, 0.0, ACCENT_SOFT());
                        p.rect_filled(rr, 0.0, ACCENT_SOFT());
                    } else if resp.hovered() {
                        p.rect_filled(lr, 0.0, HOVER());
                        p.rect_filled(rr, 0.0, HOVER());
                    }
                    for (r, meta, left) in [(lr, n.left, true), (rr, n.right, false)] {
                        let Some(m) = meta else { continue };
                        let fg = side_color(n, left);
                        let pp = ui.painter_at(r);
                        let indent = 12.0 + row.depth as f32 * 18.0;
                        let x = r.min.x + indent;
                        let cy = r.center().y;
                        if n.is_dir {
                            let open = self.expanded.contains(&n.rel);
                            chevron(&pp, pos2(x + 5.0, cy), open, fg);
                        }
                        let ir = Rect::from_min_size(pos2(x + 14.0, cy - 7.5), vec2(15.0, 15.0));
                        let icol = if n.is_dir { FOLDER() } else if n.status == Status::Same { FAINT() } else { fg };
                        paint_icon(&pp, ir, if n.is_dir { Icon::Folder } else { Icon::File }, icol);
                        let size = if n.is_dir { String::new() } else { human_size(m.size) };
                        let time = m.modified.map(fmt_time).unwrap_or_default();
                        paint_cols(&pp, r, indent + 34.0, &n.name, &size, &time, fg, ui_font(13.0));
                    }
                    // 中间一栏：只在一边的显示复制箭头；比较过内容的显示 = 或 ≠
                    let gc = pos2(rect.min.x + half + GUTTER / 2.0, rect.center().y);
                    let pill_r = Rect::from_center_size(gc, vec2(44.0, 18.0));
                    let orphan = matches!(n.status, Status::OnlyLeft | Status::OnlyRight);
                    let pill_hover = orphan && ui.rect_contains_pointer(pill_r);
                    match (n.status, n.content) {
                        (Status::OnlyLeft | Status::OnlyRight, _) => {
                            // 只在一边：圆角底 + 实心箭头，点了复制到另一边
                            let (bg, fg) = if pill_hover { (BLUE(), Color32::WHITE) } else { (BLUE_SOFT(), BLUE()) };
                            p.rect_filled(pill_r, CornerRadius::same(9), bg);
                            solid_arrow(p, gc, n.status == Status::OnlyLeft, fg);
                        }
                        (_, Some(true)) => {
                            p.text(gc, egui::Align2::CENTER_CENTER, "=", ui_font(15.0), FAINT());
                        }
                        (_, Some(false)) => {
                            p.text(gc, egui::Align2::CENTER_CENTER, "≠", ui_font(15.0), RED());
                        }
                        _ => {}
                    }
                    if matches!(n.status, Status::OnlyLeft | Status::OnlyRight) {
                        let tip = if n.status == Status::OnlyLeft { "Copy to right" } else { "Copy to left" };
                        let presp = ui.interact(pill_r, ui.scope_id().with(("pill", &n.rel)), Sense::click());
                        if presp.on_hover_text(tip).clicked() {
                            let d = if n.status == Status::OnlyLeft { Dir::ToRight } else { Dir::ToLeft };
                            copy = Some((n.rel.clone(), d));
                        }
                    } else if n.content.is_some() {
                        let tip = if n.content == Some(true) { "Contents are the same" } else { "Contents are different" };
                        ui.interact(pill_r, ui.scope_id().with(("res", &n.rel)), Sense::hover()).on_hover_text(tip);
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
                // 点下面的空白处取消选择
                let rest = ui.available_rect_before_wrap();
                if rest.height() > 0.0 && ui.allocate_rect(rest, Sense::click()).clicked() {
                    deselect = true;
                }
            });
        }
        if deselect {
            self.selected = None;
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
        let mut x = rect.min.x + 4.0;
        if let Some(msg) = &self.message {
            p.text(pos2(x, y), egui::Align2::LEFT_CENTER, msg, ui_font(12.5), DIFF_FG());
            return;
        }
        if let Some(job) = &self.job {
            let (d, t) = (job.done.load(Ordering::Relaxed), job.total.load(Ordering::Relaxed));
            let text = if t == 0 { format!("Scanning folders… {d}") } else { format!("Comparing contents {d} / {t}") };
            p.text(pos2(x, y), egui::Align2::LEFT_CENTER, text, ui_font(12.0), MUTED());
            return;
        }
        if !self.opened {
            return;
        }
        let mut c = Counts::default();
        count(&self.tree, &mut c);
        for (text, col) in [
            (format!("{} files listed", c.total()), MUTED()),
            (format!("Different {}", c.diff), RED()),
            (format!("Newer {}", c.newer), RED()),
            (format!("Orphans {}", c.orphan), BLUE()),
            (format!("Same {}", c.same), GRAY()),
        ] {
            x = p.text(pos2(x, y), egui::Align2::LEFT_CENTER, text, ui_font(12.0), col).max.x + 18.0;
        }
        if let Some(e) = self.elapsed {
            let t = format!("Time: {:.2} s", e.as_secs_f32());
            p.text(pos2(rect.max.x - 4.0, y), egui::Align2::RIGHT_CENTER, t, ui_font(12.0), MUTED());
        }
    }

    fn confirm_dialog(&mut self, ui: &mut egui::Ui) {
        let Some((rel, dir)) = self.confirm.clone() else { return };
        let side = if dir == Dir::ToRight { "right" } else { "left" };
        let mut answer = None;
        egui::Modal::new(egui::Id::unique("diffy_confirm_copy")).show(ui.ctx(), |ui| {
            ui.set_width(360.0);
            ui.label(egui::RichText::new("Overwrite File").font(bold_font(15.0)));
            ui.add_space(6.0);
            ui.label(format!("This will overwrite “{}” on the {side} with the other side.", rel.display()));
            ui.add_space(12.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if button(ui, None, "Overwrite", Btn::Primary, true).clicked() {
                    answer = Some(true);
                }
                if button(ui, None, "Cancel", Btn::Normal, true).clicked() {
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

/// 一侧文字的颜色：只在这边有 = 蓝，这边较新 = 红、较旧 = 黑，两边相同 = 灰，还没比较 = 黑。
/// 内容不同的文件按修改时间判断哪边较新；时间一样就两边都红。
fn side_color(n: &Node, left: bool) -> Color32 {
    let newer_is_left = |l: Option<Meta>, r: Option<Meta>| -> Option<bool> {
        let (a, b) = (l?.modified?, r?.modified?);
        let gap = a.duration_since(b).or_else(|_| b.duration_since(a)).map_or(0, |d| d.as_secs());
        (gap > TIME_TOLERANCE).then_some(a > b)
    };
    let by_newer = |newer_left: bool| if newer_left == left { RED() } else { INK() };
    match n.status {
        Status::Same => GRAY(),
        Status::OnlyLeft | Status::OnlyRight => BLUE(),
        Status::LeftNewer => by_newer(true),
        Status::RightNewer => by_newer(false),
        Status::Different if !n.is_dir => match newer_is_left(n.left, n.right) {
            Some(newer_left) => by_newer(newer_left),
            None => RED(),
        },
        Status::Different => RED(),
        Status::Unknown => INK(),
    }
}

/// 一栏里画三列：名称（从 name_x 开始）、大小（右对齐）、修改时间（右对齐）。
fn paint_cols(p: &egui::Painter, r: Rect, name_x: f32, name: &str, size: &str, time: &str, color: Color32, font: egui::FontId) {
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
fn chevron(p: &egui::Painter, c: egui::Pos2, open: bool, color: Color32) {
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

fn all_dirs(nodes: &[Node], set: &mut HashSet<PathBuf>) {
    for n in nodes.iter().filter(|n| n.is_dir) {
        set.insert(n.rel.clone());
        all_dirs(&n.children, set);
    }
}

#[derive(Default)]
struct Counts {
    diff: usize,
    newer: usize,
    orphan: usize,
    same: usize,
}

impl Counts {
    fn total(&self) -> usize {
        self.diff + self.newer + self.orphan + self.same
    }
}

/// 只数已经列出来的文件。
fn count(nodes: &[Node], c: &mut Counts) {
    for n in nodes {
        if n.is_dir {
            count(&n.children, c);
        } else {
            match n.status {
                Status::Different => c.diff += 1,
                Status::LeftNewer | Status::RightNewer => c.newer += 1,
                Status::OnlyLeft | Status::OnlyRight => c.orphan += 1,
                Status::Same => c.same += 1,
                Status::Unknown => {}
            }
        }
    }
}

/// 重新列出后，把之前内容比较的结果搬过来（两边大小和时间都没变才算）。
fn merge_old(new: &mut [Node], old: &[Node]) {
    for n in new {
        let Some(o) = old.iter().find(|o| o.name == n.name && o.is_dir == n.is_dir) else { continue };
        if n.is_dir {
            merge_old(&mut n.children, &o.children);
        } else if o.content.is_some() && o.left == n.left && o.right == n.right {
            n.content = o.content;
            n.status = o.status;
        }
    }
}

/// 从下往上算出文件夹的状态：里面有任何不同就是不同，全部相同才是相同，否则未知。
fn refresh_dirs(nodes: &mut [Node]) {
    for n in nodes {
        if !n.is_dir {
            continue;
        }
        refresh_dirs(&mut n.children);
        if n.left.is_some() && n.right.is_some() && n.loaded {
            n.status = if n.children.iter().any(|c| c.status.is_diff()) {
                Status::Different
            } else if n.children.iter().all(|c| c.status == Status::Same) {
                Status::Same
            } else {
                Status::Unknown
            };
        }
    }
}

// ---------------------------------------------------------------- 扫描和比较

/// 快速比较：只看有没有、大小和修改时间。
fn quick_status(l: Option<Meta>, r: Option<Meta>, is_dir: bool) -> Status {
    match (l, r) {
        (Some(_), None) => Status::OnlyLeft,
        (None, Some(_)) => Status::OnlyRight,
        _ if is_dir => Status::Unknown,
        (Some(a), Some(b)) if a.size != b.size => Status::Different,
        (Some(a), Some(b)) => match (a.modified, b.modified) {
            (Some(x), Some(y)) => {
                let gap = x.duration_since(y).or_else(|_| y.duration_since(x)).map_or(0, |d| d.as_secs());
                if gap <= TIME_TOLERANCE {
                    Status::Same
                } else if x > y {
                    Status::LeftNewer
                } else {
                    Status::RightNewer
                }
            }
            _ => Status::Same,
        },
        (None, None) => Status::Unknown,
    }
}

fn read_meta(p: &Path) -> Option<Meta> {
    let md = std::fs::metadata(p).ok()?;
    Some(Meta { size: md.len(), modified: md.modified().ok() })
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

/// 列出 l、r 下的条目。deep 为真时一直读到底；jobs 不为空时，大小相同的文件对放进去等着比内容。
/// folders 记录读了多少个文件夹（显示进度用）。
fn scan(
    l: Option<&Path>,
    r: Option<&Path>,
    rel: &Path,
    deep: bool,
    mut jobs: Option<&mut Vec<(PathBuf, PathBuf)>>,
    cancel: &AtomicBool,
    folders: &AtomicUsize,
) -> Vec<Node> {
    if cancel.load(Ordering::Relaxed) {
        return Vec::new();
    }
    folders.fetch_add(1, Ordering::Relaxed);
    let le = read_entries(l);
    let re = read_entries(r);
    let mut keys: Vec<&(bool, String)> = le.keys().chain(re.keys()).collect();
    keys.sort_by(|a, b| (a.0, a.1.to_lowercase()).cmp(&(b.0, b.1.to_lowercase())));
    keys.dedup();
    let mut out = Vec::with_capacity(keys.len());
    for key in keys {
        let (is_file, name) = key;
        let is_dir = !is_file;
        let lm = le.get(key).copied();
        let rm = re.get(key).copied();
        let child_rel = rel.join(name);
        let lp = l.filter(|_| lm.is_some()).map(|p| p.join(name));
        let rp = r.filter(|_| rm.is_some()).map(|p| p.join(name));
        let mut n = Node {
            name: name.clone(),
            rel: child_rel,
            is_dir,
            left: lm,
            right: rm,
            status: quick_status(lm, rm, is_dir),
            content: None,
            job: None,
            children: Vec::new(),
            loaded: false,
        };
        if is_dir && deep {
            n.children = scan(lp.as_deref(), rp.as_deref(), &n.rel, true, jobs.as_deref_mut(), cancel, folders);
            n.loaded = true;
        } else if !is_dir {
            if let (Some(jobs), Some(a), Some(b)) = (jobs.as_deref_mut(), lm, rm) {
                if a.size == b.size {
                    n.job = Some(jobs.len());
                    jobs.push((lp.clone().unwrap(), rp.clone().unwrap()));
                } else {
                    n.content = Some(false);
                }
            }
        }
        out.push(n);
    }
    out
}

/// 后台任务本体。target 为 None 表示整个文件夹，否则是 (相对路径, 是否文件夹)。
fn run_job(
    l: &Path,
    r: &Path,
    target: Option<(PathBuf, bool)>,
    contents: bool,
    done: &AtomicUsize,
    total: &AtomicUsize,
    cancel: &AtomicBool,
) -> Done {
    let mut jobs = Vec::new();
    let jobs_opt = if contents { Some(&mut jobs) } else { None };
    let mut nodes = match &target {
        None => scan(Some(l), Some(r), Path::new(""), true, jobs_opt, cancel, done),
        Some((rel, is_dir)) => {
            let (lp, rp) = (l.join(rel), r.join(rel));
            let (lm, rm) = (read_meta(&lp), read_meta(&rp));
            let name = rel.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            let mut n = Node {
                name,
                rel: rel.clone(),
                is_dir: *is_dir,
                left: lm,
                right: rm,
                status: quick_status(lm, rm, *is_dir),
                content: None,
                job: None,
                children: Vec::new(),
                loaded: *is_dir,
            };
            if *is_dir {
                let (lp, rp) = (lm.map(|_| lp), rm.map(|_| rp));
                n.children = scan(lp.as_deref(), rp.as_deref(), rel, true, jobs_opt, cancel, done);
            } else if let (true, Some(a), Some(b)) = (contents, lm, rm) {
                if a.size == b.size {
                    n.job = Some(0);
                    jobs.push((lp, rp));
                } else {
                    n.content = Some(false);
                }
            }
            vec![n]
        }
    };
    if contents {
        total.store(jobs.len().max(1), Ordering::Relaxed);
        done.store(0, Ordering::Relaxed);
        let results = compare_parallel(&jobs, done, cancel);
        apply_results(&mut nodes, &results);
    }
    refresh_dirs(&mut nodes);
    match target {
        None => Done::Root(nodes),
        Some(_) => Done::Node(nodes.pop().unwrap()),
    }
}

/// 多线程比较文件内容。每个线程从共享计数器领任务。
fn compare_parallel(jobs: &[(PathBuf, PathBuf)], done: &AtomicUsize, cancel: &AtomicBool) -> Vec<bool> {
    let results: Vec<AtomicBool> = jobs.iter().map(|_| Default::default()).collect();
    let next = AtomicUsize::new(0);
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(2, 16);
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                let mut buf_a = vec![0u8; 256 * 1024];
                let mut buf_b = vec![0u8; 256 * 1024];
                loop {
                    if cancel.load(Ordering::Relaxed) {
                        break;
                    }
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

/// 填入内容比较结果：内容相同就算相同（不管修改时间），不同就算不同。
fn apply_results(nodes: &mut [Node], results: &[bool]) {
    for n in nodes {
        if let Some(j) = n.job.take() {
            let same = results[j];
            n.content = Some(same);
            n.status = if same { Status::Same } else { Status::Different };
        } else if n.content == Some(false) {
            n.status = Status::Different;
        }
        apply_results(&mut n.children, results);
    }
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

    fn setup(name: &str) -> (PathBuf, PathBuf) {
        let root = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&root);
        let (l, r) = (root.join("l"), root.join("r"));
        for d in [&l, &r] {
            std::fs::create_dir_all(d.join("sub")).unwrap();
            std::fs::write(d.join("same.txt"), "x").unwrap();
        }
        std::fs::write(l.join("sub/a.txt"), "aaa").unwrap();
        std::fs::write(r.join("sub/a.txt"), "aab").unwrap(); // 大小相同、内容不同
        std::fs::write(l.join("only.txt"), "1").unwrap();
        (l, r)
    }

    #[test]
    fn open_lists_without_reading_contents() {
        let (l, r) = setup("diffy_folder_open");
        let mut f = FolderCompare::default();
        f.set_paths(&l, &r);
        f.open();
        assert!(f.opened);
        let get = |name: &str| f.tree.iter().find(|n| n.name == name).unwrap();
        assert!(get("only.txt").status == Status::OnlyLeft);
        // 子文件夹还没读
        assert!(get("sub").status == Status::Unknown && !get("sub").loaded);
        assert!(get("same.txt").content.is_none());
        // 展开后读下一层：a.txt 大小相同、时间相同，快速比较认为相同
        f.expanded.insert(PathBuf::from("sub"));
        f.load_expanded();
        assert!(get_sub(&f, "a.txt").status == Status::Same);
    }

    fn get_sub<'a>(f: &'a FolderCompare, name: &str) -> &'a Node {
        f.tree.iter().find(|n| n.name == "sub").unwrap().children.iter().find(|n| n.name == name).unwrap()
    }

    #[test]
    fn compare_contents_finds_differences() {
        let (l, r) = setup("diffy_folder_contents");
        let (d, t, c) = (AtomicUsize::new(0), AtomicUsize::new(0), AtomicBool::new(false));
        let Done::Root(tree) = run_job(&l, &r, None, true, &d, &t, &c) else { panic!() };
        let get = |name: &str| tree.iter().find(|n| n.name == name).unwrap();
        assert!(get("same.txt").status == Status::Same && get("same.txt").content == Some(true));
        assert!(get("only.txt").status == Status::OnlyLeft);
        assert!(get("sub").status == Status::Different);
        assert!(get("sub").children[0].content == Some(false));
        // 只比较一个文件
        let Done::Node(n) = run_job(&l, &r, Some((PathBuf::from("sub/a.txt"), false)), true, &d, &t, &c) else { panic!() };
        assert!(n.status == Status::Different && n.content == Some(false));
    }
}

/// 测速：DIFFY_A、DIFFY_B 设成两个文件夹后运行
/// `cargo test --release speed -- --ignored --nocapture`
#[test]
#[ignore]
fn speed() {
    let a = std::env::var("DIFFY_A").expect("set DIFFY_A");
    let b = std::env::var("DIFFY_B").expect("set DIFFY_B");
    let (d, t, c) = (AtomicUsize::new(0), AtomicUsize::new(0), AtomicBool::new(false));
    let start = Instant::now();
    let Done::Root(tree) = run_job(Path::new(&a), Path::new(&b), None, true, &d, &t, &c) else { panic!() };
    let mut n = Counts::default();
    count(&tree, &mut n);
    println!("files={} diff={} orphan={} same={} time={:.2}s", n.total(), n.diff, n.orphan, n.same, start.elapsed().as_secs_f32());
}
