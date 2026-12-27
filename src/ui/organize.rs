//! Organize tab: pick a folder, look over what would move, then move it.

use super::app::App;
use super::procs::HEADER_H;
use super::widgets::{self, bold, cr, font, BtnStyle};
use crate::organize::Move;
use eframe::egui::{self, Align2, Id, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2};
use std::path::PathBuf;
use std::sync::mpsc;

#[derive(Default)]
pub struct Organize {
    pub folder: Option<PathBuf>,
    moves: Vec<Move>,
    /// The folder being looked through.
    job: Option<mpsc::Receiver<Result<Vec<Move>, String>>>,
    error: Option<String>,
}

impl Organize {
    pub fn open(&mut self, folder: PathBuf, ctx: &egui::Context) {
        let (tx, rx) = mpsc::channel();
        let (dir, ctx) = (folder.clone(), ctx.clone());
        // ponytail: no cancel or progress; add them if big folders make the wait long
        std::thread::spawn(move || {
            let _ = tx.send(crate::organize::plan(&dir));
            ctx.request_repaint();
        });
        *self = Organize { folder: Some(folder), moves: Vec::new(), job: Some(rx), error: None };
    }
}

impl App {
    pub fn organize_ui(&mut self, ui: &mut Ui, screen: Rect) {
        let t = self.theme.clone();
        if let Some(rx) = &self.organize.job {
            if let Ok(result) = rx.try_recv() {
                match result {
                    Ok(moves) => self.organize.moves = moves,
                    Err(e) => self.organize.error = Some(e),
                }
                self.organize.job = None;
            }
        }
        let ctx = ui.ctx().clone();
        let blocked = self.modal.is_some();
        let w = (screen.width() - 48.0).min(820.0);
        let left = screen.center().x - w / 2.0;
        let top = screen.top() + HEADER_H + 34.0;
        ui.painter().text(Pos2::new(left, top), Align2::LEFT_CENTER, "Organize a folder", bold(20.0), t.text);
        let sub = match &self.organize.folder {
            Some(f) => f.to_string_lossy().into_owned(),
            None => "Sorts the loose files into folders. You see every move first, and can undo it.".into(),
        };
        ui.painter().text(Pos2::new(left, top + 25.0), Align2::LEFT_CENTER, widgets::truncate(ui.painter(), &sub, &font(13.0), w), font(13.0), t.text_dim);

        let y = top + 46.0;
        let button = |x: f32, width: f32| Rect::from_min_size(Pos2::new(x, y), Vec2::new(width, 30.0));
        let choose = widgets::button(ui, button(left, 140.0), Id::new("org-choose"), "Choose folder", None, BtnStyle::Primary, &t);
        if choose.clicked() && !blocked {
            if let Some(f) = rfd::FileDialog::new().set_title("Choose a folder to organize").pick_folder() {
                self.organize.open(f, &ctx);
            }
        }
        let n = self.organize.moves.iter().filter(|m| m.on).count();
        let label = if n == 1 { "Move 1 file".to_string() } else { format!("Move {n} files") };
        let go = widgets::button_ex(ui, button(left + 150.0, 140.0), Id::new("org-go"), &label, None, BtnStyle::Primary, &t, n > 0);
        if go.clicked() && n > 0 && !blocked {
            if let Some(root) = self.organize.folder.clone() {
                let result = crate::organize::apply(&root, &self.organize.moves);
                self.organize_report(result, "moved");
                self.organize.open(root, &ctx);
            }
        }
        if crate::organize::can_undo() {
            let undo = widgets::button(ui, button(left + w - 130.0, 130.0), Id::new("org-undo"), "Undo last move", None, BtnStyle::Ghost, &t);
            if undo.clicked() && !blocked {
                let result = crate::organize::undo();
                self.organize_report(result, "put back");
                if let Some(root) = self.organize.folder.clone() {
                    self.organize.open(root, &ctx);
                }
            }
        }

        let list = Rect::from_min_max(Pos2::new(left, y + 44.0), Pos2::new(left + w + 14.0, screen.bottom() - 12.0));
        let note = if let Some(e) = &self.organize.error {
            Some(e.as_str())
        } else if self.organize.job.is_some() {
            Some("Looking through the folder…")
        } else if self.organize.folder.is_some() && self.organize.moves.is_empty() {
            Some("Nothing to move: there are no loose files it knows how to sort.")
        } else {
            None
        };
        if let Some(note) = note {
            ui.painter().text(Pos2::new(screen.center().x, list.top() + 40.0), Align2::CENTER_CENTER, note, font(14.0), t.text_dim);
            return;
        }
        let moves = &mut self.organize.moves;
        let mut inner = ui.new_child(egui::UiBuilder::new().max_rect(list));
        egui::ScrollArea::vertical().id_salt("org-rows").auto_shrink([false, false]).show(&mut inner, |ui| {
            let (area, _) = ui.allocate_exact_size(Vec2::new(w, moves.len() as f32 * 50.0), Sense::hover());
            for (i, m) in moves.iter_mut().enumerate() {
                let r = Rect::from_min_size(area.min + Vec2::new(0.0, i as f32 * 50.0), Vec2::new(w, 44.0));
                if !ui.is_rect_visible(r) {
                    continue;
                }
                ui.painter().rect_filled(r, cr(9.0), t.surface);
                ui.painter().rect_stroke(r, cr(9.0), Stroke::new(1.0, t.stroke), StrokeKind::Inside);
                let cy = r.center().y;
                let tick = Rect::from_min_size(Pos2::new(r.left() + 10.0, cy - 11.0), Vec2::splat(22.0));
                ui.add_enabled_ui(!blocked, |ui| widgets::checkbox(ui, tick, Id::new("org-on").with(i), &mut m.on, "", &t));
                let (x, room) = (r.left() + 42.0, (w - 60.0) / 2.0);
                let file = m.from.file_name().unwrap_or_default().to_string_lossy();
                let to = m.to.to_string_lossy();
                let lines = [(x, cy - 8.0, &*file, bold(13.0), t.text), (x, cy + 10.0, m.why.as_str(), font(11.5), t.text_faint), (x + room + 8.0, cy, &*to, font(12.5), t.text_dim)];
                for (x, y, text, f, ink) in lines {
                    ui.painter().text(Pos2::new(x, y), Align2::LEFT_CENTER, widgets::truncate(ui.painter(), text, &f, room), f, ink);
                }
                // the full text of what is cut off
                ui.interact(r.with_min_x(x), Id::new("org-row").with(i), Sense::hover()).on_hover_text(format!("{file}\n{to}\n{}", m.why));
            }
        });
    }

    fn organize_report(&mut self, result: Result<(usize, Vec<String>), String>, verb: &str) {
        match result {
            Ok((n, failed)) => {
                self.toasts.push(format!("{n} {} {verb}", if n == 1 { "file" } else { "files" }), self.theme.accent);
                if let Some(first) = failed.first() {
                    self.toasts.push(format!("{} not {verb}. {first}", failed.len()), self.theme.danger);
                }
            }
            Err(e) => self.toasts.push(e, self.theme.danger),
        }
    }
}
