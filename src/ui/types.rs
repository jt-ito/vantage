//! The scan screen's list "by type": every file below the folder, sorted into videos, photos and so on.

use super::app::{App, CtxMenu};
use super::lucide::Lu;
use super::theme::with_alpha;
use super::widgets::{self, bold, cr, font};
use crate::scan::types::{Index, TYPES};
use crate::scan::SharedTree;
use crate::tree::{fmt_count, fmt_size, Kind};
use eframe::egui::{self, Align2, Color32, Id, Pos2, Rect, Sense, Ui, Vec2};
use std::cmp::Reverse;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

const COLORS: [[u8; 3]; 8] = [[239, 111, 108], [86, 180, 233], [178, 132, 240], [120, 200, 120], [240, 170, 80], [110, 140, 235], [80, 200, 190], [150, 150, 165]];

/// The index of one folder, filled in the background.
struct Found {
    /// The folder, how many deletions had happened and which scan: any changing means reading again.
    key: (String, usize, usize),
    index: Arc<Mutex<Index>>,
    cancel: Arc<AtomicBool>,
    open: Option<usize>,
}

impl Drop for Found {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

/// How the scan screen's list is shown.
#[derive(Default)]
pub struct DiskList {
    pub by_name: bool,
    pub by_type: bool,
    found: Option<Found>,
}

/// Servers, cloud storage and the demo: only what the scan kept can be sorted.
fn from_tree(tree: &SharedTree, folder: u32) -> Index {
    let t = tree.read().unwrap();
    let mut index = Index { done: true, ..Default::default() };
    let mut stack = vec![folder];
    while let Some(id) = stack.pop() {
        for c in t.children(id) {
            let n = t.get(c);
            match n.kind {
                Kind::Dir => stack.push(c),
                Kind::File => index.add(&n.name, n.size, || t.path(c)),
                Kind::SmallFiles => index.unnamed += n.files as u64,
                _ => {}
            }
        }
    }
    index
}

/// The tree's node for a file, listing its folder's small files first if it's among them.
fn node_for(tree: &SharedTree, path: &str) -> Option<u32> {
    let (near, exact) = tree.read().unwrap().find_path(path);
    if exact {
        return Some(near);
    }
    let small = {
        let t = tree.read().unwrap();
        if near == crate::tree::NONE {
            return None;
        }
        let small = t.children(near).find(|c| t.get(*c).kind == Kind::SmallFiles);
        small
    }?;
    crate::scan::local::expand_small(tree, small);
    let (node, exact) = tree.read().unwrap().find_path(path);
    exact.then_some(node)
}

impl App {
    pub fn types_ui(&mut self, ui: &mut Ui, area: Rect, si: usize) {
        let t = self.theme.clone();
        let s = &self.sessions[si];
        let note = |ui: &Ui, text: &str| {
            let g = ui.painter().layout(text.to_string(), font(13.0), t.text_faint, area.width() - 16.0);
            ui.painter().galley(area.min + Vec2::new(8.0, 12.0), g, t.text_faint);
        };
        let (tree, folder, local) = (s.tree.clone(), s.view.node, s.source().is_local());
        // the fast scan hands everything over at once
        if s.is_scanning() && (!local || *s.progress.status.lock().unwrap() == "Fast scan") {
            return note(ui, "Available when the scan is done.");
        }
        let deleted = s.delete.as_ref().filter(|d| d.finished.load(Ordering::Relaxed)).map_or(0, |d| Arc::as_ptr(d) as usize);
        let key = (tree.read().unwrap().path(folder), deleted, Arc::as_ptr(&s.progress) as usize);
        // the whole scan: its own index, filled as it goes (until something is deleted)
        let own = s.progress.types.clone().filter(|_| folder == tree.read().unwrap().root && deleted == 0);
        if self.disk_list.found.as_ref().is_none_or(|f| f.key != key) {
            let cancel = Arc::new(AtomicBool::new(false));
            let index = if let Some(own) = own {
                own
            } else if local {
                let index = Arc::new(Mutex::new(Index::default()));
                // a root with no path holds several drives: read each of them
                let roots: Vec<std::path::PathBuf> = if key.0.is_empty() {
                    let t = tree.read().unwrap();
                    t.children(folder).map(|c| t.path_buf(c)).collect()
                } else {
                    vec![std::path::PathBuf::from(&key.0)]
                };
                let (out, stop, ctx) = (index.clone(), cancel.clone(), ui.ctx().clone());
                std::thread::spawn(move || {
                    let mut shown = Instant::now();
                    for root in roots {
                        crate::scan::local::walk_files(&root, &stop, |dir, files| {
                            let mut i = out.lock().unwrap();
                            for (name, size) in files {
                                i.add(&name, size, || dir.join(&name).to_string_lossy().into_owned());
                            }
                            if shown.elapsed().as_millis() > 200 {
                                shown = Instant::now();
                                ctx.request_repaint();
                            }
                        });
                    }
                    out.lock().unwrap().done = true;
                    ctx.request_repaint();
                });
                index
            } else {
                Arc::new(Mutex::new(from_tree(&tree, folder)))
            };
            // the same folder read again (a fast scan taking over) stays on the type that was open
            let open = self.disk_list.found.as_ref().filter(|f| f.key.0 == key.0).and_then(|f| f.open);
            self.disk_list.found = Some(Found { key: key.clone(), index, cancel, open });
        }
        let Some(found) = &self.disk_list.found else { return };
        let (index, mut open) = (found.index.clone(), found.open);
        let index = index.lock().unwrap();
        let color = |i: usize| Color32::from_rgb(COLORS[i][0], COLORS[i][1], COLORS[i][2]);
        let mut y = area.top();
        if !index.done {
            ui.painter().text(Pos2::new(area.left() + 8.0, y + 9.0), Align2::LEFT_CENTER, format!("Reading… {} files", fmt_count(index.groups.iter().map(|g| g.count).sum())), font(12.0), t.text_faint);
            y += 22.0;
        }

        match open {
            None => {
                let mut order: Vec<usize> = (0..TYPES.len()).filter(|i| index.groups[*i].count > 0).collect();
                if self.disk_list.by_name {
                    order.sort_by_key(|i| (*i == TYPES.len() - 1, TYPES[*i].0));
                } else {
                    order.sort_by_key(|i| Reverse(index.groups[*i].size));
                }
                let most = index.groups.iter().map(|g| g.size).max().unwrap_or(0).max(1);
                for i in &order {
                    let g = &index.groups[*i];
                    let r = Rect::from_min_size(Pos2::new(area.left(), y), Vec2::new(area.width(), 40.0));
                    if r.bottom() > area.bottom() {
                        break;
                    }
                    let resp = ui.interact(r, Id::new(("type", *i)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
                    let p = ui.painter();
                    if resp.hovered() {
                        p.rect_filled(r, cr(8.0), t.surface_hi);
                    }
                    p.circle_filled(Pos2::new(r.left() + 16.0, r.top() + 14.0), 5.0, color(*i));
                    p.text(Pos2::new(r.left() + 30.0, r.top() + 14.0), Align2::LEFT_CENTER, TYPES[*i].0, font(13.0), t.text);
                    let size = p.text(Pos2::new(r.right() - 12.0, r.top() + 14.0), Align2::RIGHT_CENTER, fmt_size(g.size), bold(12.5), t.text);
                    p.text(Pos2::new(size.left() - 10.0, r.top() + 14.0), Align2::RIGHT_CENTER, format!("{} {}", fmt_count(g.count), if g.count == 1 { "file" } else { "files" }), font(11.0), t.text_faint);
                    let bar = Rect::from_min_size(Pos2::new(r.left() + 30.0, r.top() + 28.0), Vec2::new(r.width() - 42.0, 4.0));
                    p.rect_filled(bar, cr(2.0), with_alpha(t.surface_hi, 0.8));
                    p.rect_filled(Rect::from_min_size(bar.min, Vec2::new((bar.width() * (g.size as f64 / most as f64) as f32).max(4.0), 4.0)), cr(2.0), color(*i));
                    if resp.clicked() {
                        open = Some(*i);
                    }
                    y += 42.0;
                }
                if index.done && order.is_empty() {
                    note(ui, "No files here.");
                }
                if index.unnamed > 0 && y + 20.0 < area.bottom() {
                    ui.painter().text(Pos2::new(area.left() + 8.0, y + 12.0), Align2::LEFT_CENTER, format!("{} small files not listed by the scan", fmt_count(index.unnamed)), font(11.0), t.text_faint);
                }
            }
            Some(i) => {
                let g = &index.groups[i];
                let back = Rect::from_min_size(Pos2::new(area.left(), y), Vec2::new(area.width(), 28.0));
                let resp = ui.interact(back, Id::new("type-back"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
                if resp.hovered() {
                    ui.painter().rect_filled(back, cr(8.0), t.surface_hi);
                }
                super::lucide::draw(ui.painter(), Lu::ChevronLeft, Rect::from_center_size(Pos2::new(back.left() + 14.0, back.center().y), Vec2::splat(14.0)), t.text_dim);
                ui.painter().text(Pos2::new(back.left() + 30.0, back.center().y), Align2::LEFT_CENTER, format!("All types  /  {}", TYPES[i].0), bold(12.5), t.text);
                if resp.clicked() {
                    open = None;
                }
                y += 32.0;
                let mut files: Vec<(u64, &str)> = g.top.iter().map(|f| (f.0 .0, f.0 .1.as_str())).collect();
                // the folder being looked at goes without saying
                let base = key.0.as_str();
                let name = |p: &str| p.rsplit(['/', '\\']).next().unwrap_or(p).to_lowercase();
                if self.disk_list.by_name {
                    files.sort_by_cached_key(|f| name(f.1));
                } else {
                    files.sort_unstable_by(|a, b| b.cmp(a));
                }
                let shown = if g.count > files.len() as u64 { format!("The largest {} of {} files", files.len(), fmt_count(g.count)) } else { "Double-click opens, right-click for more".into() };
                ui.painter().text(Pos2::new(area.left() + 8.0, y + 6.0), Align2::LEFT_CENTER, shown, font(11.0), t.text_faint);
                y += 18.0;
                let list = Rect::from_min_max(Pos2::new(area.left(), y), area.max);
                let mut child = ui.new_child(egui::UiBuilder::new().max_rect(list));
                child.spacing_mut().item_spacing.y = 0.0;
                let mut menu = None;
                egui::ScrollArea::vertical().id_salt(("type-files", i)).auto_shrink([false, false]).show_rows(&mut child, 40.0, files.len(), |ui, range| {
                    for k in range {
                        let (size, path) = files[k];
                        let (r, resp) = ui.allocate_exact_size(Vec2::new(list.width() - 10.0, 40.0), Sense::click());
                        let p = ui.painter();
                        if resp.hovered() {
                            p.rect_filled(r, cr(8.0), t.surface_hi);
                        }
                        let cut = path.rfind(['/', '\\']).map_or(0, |c| c + 1);
                        let sw = p.text(Pos2::new(r.right() - 8.0, r.center().y), Align2::RIGHT_CENTER, fmt_size(size), bold(12.0), t.text_dim);
                        let room = sw.left() - r.left() - 18.0;
                        p.text(Pos2::new(r.left() + 8.0, r.top() + 13.0), Align2::LEFT_CENTER, widgets::truncate(p, &path[cut..], &font(13.0), room), font(13.0), t.text);
                        p.text(Pos2::new(r.left() + 8.0, r.top() + 29.0), Align2::LEFT_CENTER, widgets::truncate(p, path[..cut].strip_prefix(base).map(|r| r.trim_start_matches(['/', '\\'])).filter(|r| !r.is_empty()).unwrap_or(if path[..cut].starts_with(base) { "In this folder" } else { &path[..cut] }), &font(10.5), room), font(10.5), t.text_faint);
                        if resp.double_clicked() && local {
                            super::app::os_open(path, false);
                        }
                        if resp.secondary_clicked() {
                            menu = Some((path.to_string(), resp.interact_pointer_pos().unwrap_or(r.center())));
                        }
                    }
                });
                if let Some((path, pos)) = menu {
                    match node_for(&tree, &path) {
                        Some(node) => self.ctx_menu = Some(CtxMenu { session: si, node, pos, opened: Instant::now() }),
                        None => self.toasts.push("That file can't be selected here".into(), t.text_faint),
                    }
                }
            }
        }
        drop(index);
        if let Some(f) = &mut self.disk_list.found {
            f.open = open;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan::types::type_of;

    #[test]
    fn a_scan_sorts_types_as_it_goes() {
        let dir = std::env::temp_dir().join(format!("vantage-live-types-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        // small enough to be folded away in the tree, and still listed by type
        for f in ["a.mp4", "sub/b.jpg", "sub/c.jpg"] {
            std::fs::write(dir.join(f), vec![1u8; 100]).unwrap();
        }
        let scan = crate::scan::local::start(dir.clone(), "t".into());
        while !scan.progress.is_done() {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        std::fs::remove_dir_all(&dir).unwrap();
        let index = scan.progress.types.as_ref().unwrap().lock().unwrap();
        assert!(index.done);
        assert_eq!((index.groups[0].count, index.groups[1].count, index.groups[1].top.len()), (1, 2, 2));
    }

    #[test]
    fn sorts_files_by_extension() {
        assert_eq!([type_of("a.MP4"), type_of("b.jpeg"), type_of("c.tar.gz"), type_of("mp4"), type_of("x.unknown")], [0, 1, 4, 7, 7]);
        let dir = std::env::temp_dir().join(format!("vantage-types-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        for (f, n) in [("a.mp4", 30_000), ("sub/b.mp4", 90_000), ("sub/c.jpg", 10_000)] {
            std::fs::write(dir.join(f), vec![1u8; n]).unwrap();
        }
        let mut index = Index::default();
        crate::scan::local::walk_files(&dir, &AtomicBool::new(false), |d, files| {
            for (name, size) in files {
                index.add(&name, size, || d.join(&name).to_string_lossy().into_owned());
            }
        });
        // a file the scan folded away gets a node of its own when asked for
        let t = crate::scan::local::scan_blocking(&dir, crate::scan::ScanLimits::default(), Default::default());
        let tree: SharedTree = Arc::new(std::sync::RwLock::new(t));
        let small = node_for(&tree, &dir.join("sub").join("c.jpg").to_string_lossy());
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(small.is_some());
        assert_eq!((index.groups[0].count, index.groups[1].count), (2, 1));
        assert!(index.groups[0].top.peek().is_some_and(|f| f.0 .1.ends_with("a.mp4")), "smallest on top");
    }
}
