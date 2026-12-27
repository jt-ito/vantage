//! Organize tab: pick a folder, look over what would move, then move it.
//! History lists earlier runs, or an attached log, and puts files back.

use super::app::App;
use super::procs::HEADER_H;
use super::theme::Theme;
use super::widgets::{self, bold, cr, font, BtnStyle};
use crate::organize::{Back, Move, Record, State};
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
    /// Earlier runs, newest first; read when first needed and after a change.
    runs: Option<Vec<Record>>,
    history: bool,
    /// The log being looked at, and what of it can go back.
    open: Option<(Record, Vec<Back>)>,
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
        *self = Organize { folder: Some(folder), job: Some(rx), ..Organize::default() };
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
        if self.organize.runs.is_none() {
            self.organize.runs = Some(crate::organize::history());
        }
        if self.organize.history {
            self.organize_history(ui, screen, left, w, top);
            return;
        }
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
        let history = widgets::button(ui, button(left + w - 90.0, 90.0), Id::new("org-history"), "History", None, BtnStyle::Ghost, &t);
        if history.clicked() && !blocked {
            self.organize.history = true;
            self.organize.error = None;
        }
        if self.organize.runs.as_ref().is_some_and(|r| !r.is_empty()) {
            let undo = widgets::button(ui, button(left + w - 230.0, 130.0), Id::new("org-undo"), "Undo last move", None, BtnStyle::Ghost, &t);
            if undo.clicked() && !blocked {
                if let Some(last) = self.organize.runs.take().and_then(|r| r.into_iter().next()) {
                    let result = last.put_back(&last.check());
                    self.organize_report(result, "put back");
                    self.organize.open(last.root, &ctx);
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
        let rows = self.organize.moves.iter_mut().map(|m| Row {
            file: m.from.file_name().unwrap_or_default().to_string_lossy().into_owned(),
            note: m.why.clone(),
            to: m.to.to_string_lossy().into_owned(),
            on: Some(&mut m.on),
        });
        list_rows(ui, list, w, rows.collect(), blocked, &t);
    }

    fn organize_history(&mut self, ui: &mut Ui, screen: Rect, left: f32, w: f32, top: f32) {
        let t = self.theme.clone();
        let blocked = self.modal.is_some();
        ui.painter().text(Pos2::new(left, top), Align2::LEFT_CENTER, "History", bold(20.0), t.text);
        let sub = match &self.organize.open {
            Some((r, _)) => format!("{} · {}", ago(r.time()), r.root.to_string_lossy()),
            None => "Choose a run to put its files back, or open a log file (.csv or .json).".into(),
        };
        ui.painter().text(Pos2::new(left, top + 25.0), Align2::LEFT_CENTER, widgets::truncate(ui.painter(), &sub, &font(13.0), w), font(13.0), t.text_dim);

        let y = top + 46.0;
        let button = |x: f32, width: f32| Rect::from_min_size(Pos2::new(x, y), Vec2::new(width, 30.0));
        let back = widgets::button(ui, button(left + w - 90.0, 90.0), Id::new("org-back"), "Back", None, BtnStyle::Ghost, &t);
        if back.clicked() && !blocked {
            if self.organize.open.take().is_none() {
                self.organize.history = false;
                // what was proposed may be out of date
                if let Some(f) = self.organize.folder.clone() {
                    self.organize.open(f, ui.ctx());
                }
            }
            self.organize.error = None;
            return;
        }
        let attach = widgets::button(ui, button(left, 140.0), Id::new("org-attach"), "Open a log file", None, BtnStyle::Primary, &t);
        if attach.clicked() && !blocked {
            if let Some(f) = rfd::FileDialog::new().set_title("Open a log of moves").add_filter("Move logs", &["csv", "json"]).pick_file() {
                self.organize_load(&f);
            }
        }
        let n = self.organize.open.as_ref().map_or(0, |(_, rows)| rows.iter().filter(|r| r.on).count());
        if self.organize.open.is_some() {
            let label = if n == 1 { "Put back 1 file".to_string() } else { format!("Put back {n} files") };
            let go = widgets::button_ex(ui, button(left + 150.0, 150.0), Id::new("org-revert"), &label, None, BtnStyle::Primary, &t, n > 0);
            if go.clicked() && n > 0 && !blocked {
                if let Some((record, rows)) = self.organize.open.take() {
                    let result = record.put_back(&rows);
                    self.organize_report(result, "put back");
                    self.organize.runs = None;
                    // show how it stands now; a finished run of ours is gone
                    if record.check().iter().any(|r| r.state != State::Back) {
                        let rows = record.check();
                        self.organize.open = Some((record, rows));
                    }
                    return;
                }
            }
        }

        let list = Rect::from_min_max(Pos2::new(left, y + 44.0), Pos2::new(left + w + 14.0, screen.bottom() - 12.0));
        let empty = self.organize.open.is_none() && self.organize.runs.as_ref().is_none_or(Vec::is_empty);
        if let Some(note) = self.organize.error.as_deref().or(empty.then_some("Nothing has been organized yet.")) {
            ui.painter().text(Pos2::new(screen.center().x, list.top() + 20.0), Align2::CENTER_CENTER, note, font(14.0), t.text_dim);
        }
        let list = if self.organize.error.is_some() { list.with_min_y(list.top() + 40.0) } else { list };

        if let Some((record, rows)) = &mut self.organize.open {
            let root = record.root.clone();
            let short = |p: &std::path::Path| p.strip_prefix(&root).unwrap_or(p).to_string_lossy().into_owned();
            let rows = rows.iter_mut().map(|r| {
                let note = match r.state {
                    State::Ready => "Can be put back",
                    State::Changed => "Changed since it was moved; tick to put it back anyway",
                    State::Back => "Already back",
                    State::Gone => "Moved or deleted since",
                    State::Taken => "Another file has its old name now",
                };
                let can = matches!(r.state, State::Ready | State::Changed);
                Row { file: short(&r.from), note: note.into(), to: format!("{} {}", if can || r.state == State::Taken { "now in" } else { "was in" }, short(r.to.parent().unwrap_or(&r.to))), on: can.then_some(&mut r.on) }
            });
            list_rows(ui, list, w, rows.collect(), blocked, &t);
            return;
        }
        let mut picked = None;
        let mut inner = ui.new_child(egui::UiBuilder::new().max_rect(list));
        egui::ScrollArea::vertical().id_salt("org-runs").auto_shrink([false, false]).show(&mut inner, |ui| {
            for (i, run) in self.organize.runs.iter().flatten().enumerate() {
                let (area, _) = ui.allocate_exact_size(Vec2::new(w, 50.0), Sense::hover());
                let r = area.with_max_y(area.top() + 44.0);
                let resp = ui.interact(r, Id::new("org-run").with(i), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
                ui.painter().rect_filled(r, cr(9.0), if resp.hovered() { t.surface_hi } else { t.surface });
                ui.painter().rect_stroke(r, cr(9.0), Stroke::new(1.0, t.stroke), StrokeKind::Inside);
                let cy = r.center().y;
                let files = if run.len() == 1 { "1 file".to_string() } else { format!("{} files", run.len()) };
                ui.painter().text(Pos2::new(r.left() + 14.0, cy - 8.0), Align2::LEFT_CENTER, format!("{files} · {}", ago(run.time())), bold(13.0), t.text);
                let root = run.root.to_string_lossy();
                ui.painter().text(Pos2::new(r.left() + 14.0, cy + 10.0), Align2::LEFT_CENTER, widgets::truncate(ui.painter(), &root, &font(11.5), w - 28.0), font(11.5), t.text_faint);
                if resp.clicked() && !blocked {
                    picked = Some(i);
                }
            }
        });
        if let Some(i) = picked {
            if let Some(record) = self.organize.runs.as_mut().map(|r| r.remove(i)) {
                let rows = record.check();
                self.organize.open = Some((record, rows));
                self.organize.error = None;
                // the list is read again on the way back
                self.organize.runs = None;
            }
        }
    }

    pub fn organize_load(&mut self, file: &std::path::Path) {
        self.organize.history = true;
        self.organize.error = None;
        match crate::organize::load(file) {
            Ok(record) => {
                let rows = record.check();
                self.organize.open = Some((record, rows));
            }
            Err(e) => {
                self.organize.open = None;
                self.organize.error = Some(e);
            }
        }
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

struct Row<'a> {
    file: String,
    note: String,
    to: String,
    /// `None` for one that can't be ticked.
    on: Option<&'a mut bool>,
}

fn list_rows(ui: &mut Ui, list: Rect, w: f32, mut rows: Vec<Row>, blocked: bool, t: &Theme) {
    let mut inner = ui.new_child(egui::UiBuilder::new().max_rect(list));
    egui::ScrollArea::vertical().id_salt("org-rows").auto_shrink([false, false]).show(&mut inner, |ui| {
        let (area, _) = ui.allocate_exact_size(Vec2::new(w, rows.len() as f32 * 50.0), Sense::hover());
        for (i, row) in rows.iter_mut().enumerate() {
            let r = Rect::from_min_size(area.min + Vec2::new(0.0, i as f32 * 50.0), Vec2::new(w, 44.0));
            if !ui.is_rect_visible(r) {
                continue;
            }
            ui.painter().rect_filled(r, cr(9.0), t.surface);
            ui.painter().rect_stroke(r, cr(9.0), Stroke::new(1.0, t.stroke), StrokeKind::Inside);
            let cy = r.center().y;
            let ink = if row.on.is_some() { t.text } else { t.text_faint };
            if let Some(on) = row.on.as_deref_mut() {
                let tick = Rect::from_min_size(Pos2::new(r.left() + 10.0, cy - 11.0), Vec2::splat(22.0));
                ui.add_enabled_ui(!blocked, |ui| widgets::checkbox(ui, tick, Id::new("org-on").with(i), on, "", t));
            }
            let (x, room) = (r.left() + 42.0, (w - 60.0) / 2.0);
            let lines = [(x, cy - 8.0, &row.file, bold(13.0), ink), (x, cy + 10.0, &row.note, font(11.5), t.text_faint), (x + room + 8.0, cy, &row.to, font(12.5), t.text_dim)];
            for (x, y, text, f, ink) in lines {
                ui.painter().text(Pos2::new(x, y), Align2::LEFT_CENTER, widgets::truncate(ui.painter(), text, &f, room), f, ink);
            }
            // the full text of what is cut off
            ui.interact(r.with_min_x(x), Id::new("org-row").with(i), Sense::hover()).on_hover_text(format!("{}\n{}\n{}", row.file, row.to, row.note));
        }
    });
}

/// How long ago, without needing the time zone.
fn ago(secs: i64) -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
    let s = (now - secs).max(0);
    let (n, unit) = match s {
        0..60 => return "just now".into(),
        60..3600 => (s / 60, "minute"),
        3600..86400 => (s / 3600, "hour"),
        _ => (s / 86400, "day"),
    };
    format!("{n} {unit}{} ago", if n == 1 { "" } else { "s" })
}
