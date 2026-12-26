//! Startup tab: what starts with Windows, each with a switch.

use super::app::App;
use super::lucide::Lu;
use super::procs::HEADER_H;
use super::theme::with_alpha;
use super::widgets::{self, bold, cr, font};
use crate::startup::{Entry, Source};
use eframe::egui::{self, Align2, Color32, Id, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2};
use std::sync::mpsc;
use std::time::{Duration, Instant};

type Answer = (String, Result<(), String>);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Order {
    Name,
    /// Those that are on first.
    On,
    /// By who they start for.
    Who,
}

impl Order {
    /// How the settings file spells it.
    const SAVED: [(Order, &'static str); 3] = [(Order::Name, "name"), (Order::On, "on"), (Order::Who, "used")];

    fn saved(text: &str) -> Order {
        Self::SAVED.iter().find(|o| o.1 == text).map_or(Order::Name, |o| o.0)
    }

    fn save_as(self) -> &'static str {
        Self::SAVED.iter().find(|o| o.0 == self).map_or("name", |o| o.1)
    }
}

fn who(e: &Entry) -> &'static str {
    match e.source {
        _ if e.locked => "Set by your organisation",
        Source::Store => "Store app",
        s if s.everyone() => "All users",
        _ => "Only you",
    }
}

/// Equal ones stay in name order, also when reversed.
fn arrange(entries: &mut [Entry], order: Order, reverse: bool) {
    entries.sort_by(|a, b| {
        let first = match order {
            Order::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
            Order::On => b.enabled.cmp(&a.enabled),
            Order::Who => who(a).cmp(who(b)),
        };
        let first = if reverse { first.reverse() } else { first };
        first.then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
}

#[derive(Default)]
pub struct Startup {
    /// Where each row is drawn, on its way to its place, and when that was.
    slide: std::collections::HashMap<(u8, String), f32>,
    slid_at: Option<Instant>,
    entries: Vec<Entry>,
    /// When the list was last read.
    at: Option<Instant>,
    /// The change being made (its source and id), and where the answer arrives.
    job: Option<((Source, String), mpsc::Receiver<Answer>)>,
}

impl App {
    pub fn startup_ui(&mut self, ui: &mut Ui, screen: Rect) {
        let t = self.theme.clone();
        let demo = crate::scan::demo::enabled();
        if let Some((_, rx)) = &self.startup.job {
            if let Ok((name, result)) = rx.try_recv() {
                if let Err(e) = result {
                    self.toasts.push(format!("{name}: {e}"), t.danger);
                }
                self.startup.job = None;
                self.startup.at = None;
            }
        }
        // other programs change the list too
        if self.startup.job.is_none() && self.startup.at.is_none_or(|a| !demo && a.elapsed() > Duration::from_secs(5)) {
            self.startup.entries = crate::startup::list();
            self.startup.at = Some(Instant::now());
            let bits = self.startup.entries.iter().fold(0, |b, e| b | crate::i18n::scripts_of(&e.name) | crate::i18n::scripts_of(&e.command));
            self.procs.name_scripts |= bits;
        }

        let w = (screen.width() - 48.0).min(820.0);
        let left = screen.center().x - w / 2.0;
        let top = screen.top() + HEADER_H + 34.0;
        ui.painter().text(Pos2::new(left, top), Align2::LEFT_CENTER, "Startup apps", bold(20.0), t.text);
        ui.painter().text(Pos2::new(left, top + 25.0), Align2::LEFT_CENTER, "These start when you sign in to Windows. Turning one off doesn't remove it.", font(13.0), t.text_dim);
        let on = self.startup.entries.iter().filter(|e| e.enabled).count();
        ui.painter().text(Pos2::new(left + w, top), Align2::RIGHT_CENTER, format!("{on} of {} on", self.startup.entries.len()), font(13.0), t.text_dim);

        // sort buttons; a second click turns the order round, and the choice is kept
        let order_now = Order::saved(&self.settings.startup_sort);
        let mut x = left + w;
        for (order, label) in [(Order::Who, "Used by"), (Order::On, "On / off"), (Order::Name, "Name")] {
            let active = order_now == order;
            let r = Rect::from_min_size(Pos2::new(x - 86.0, top + 14.0), Vec2::new(86.0, 26.0));
            x -= 92.0;
            if super::procs::pill(ui, r, Id::new("startup-sort").with(label), "", &t, active).clicked() {
                self.settings.startup_reverse = active && !self.settings.startup_reverse;
                self.settings.startup_sort = order.save_as().into();
                self.settings.save();
            }
            let tr = ui.painter().text(r.center() - Vec2::new(if active { 6.0 } else { 0.0 }, 0.0), Align2::CENTER_CENTER, label, font(12.5), t.text);
            if active {
                let (cx, cy) = (tr.right() + 9.0, r.center().y);
                let d = if self.settings.startup_reverse { -1.0 } else { 1.0 };
                ui.painter().add(egui::Shape::convex_polygon(vec![Pos2::new(cx - 4.0, cy - 2.5 * d), Pos2::new(cx + 4.0, cy - 2.5 * d), Pos2::new(cx, cy + 3.0 * d)], t.text, Stroke::NONE));
            }
        }

        let list = Rect::from_min_max(Pos2::new(left, top + 52.0), Pos2::new(left + w + 14.0, screen.bottom() - 12.0));
        if self.startup.entries.is_empty() {
            ui.painter().text(Pos2::new(screen.center().x, list.top() + 60.0), Align2::CENTER_CENTER, "Nothing starts with Windows.", font(14.0), t.text_dim);
        }
        let ctx = ui.ctx().clone();
        let mut icons = 2u32;
        let mut change = None;
        let mut entries = self.startup.entries.clone();
        arrange(&mut entries, Order::saved(&self.settings.startup_sort), self.settings.startup_reverse);
        let blocked = self.modal.is_some();
        let mut inner = ui.new_child(egui::UiBuilder::new().max_rect(list));
        egui::ScrollArea::vertical().id_salt("startup-rows").auto_shrink([false, false]).show(&mut inner, |ui| {
            let (area, _) = ui.allocate_exact_size(Vec2::new(w, entries.len() as f32 * 64.0), Sense::hover());
            // rows glide to their new places, as on the Processes tab
            let now = Instant::now();
            let dt = self.startup.slid_at.replace(now).map_or(0.0, |a| now.duration_since(a).as_secs_f32()).min(1.0 / 30.0);
            let before = std::mem::take(&mut self.startup.slide);
            for (i, e) in entries.iter().enumerate() {
                let key = (e.source as u8, e.id.clone());
                let to = i as f32 * 64.0;
                let at = before.get(&key).map_or(to, |from| super::procs::glide(*from, to, dt));
                self.startup.slide.insert(key, at);
                if at != to {
                    ui.ctx().request_repaint_after(Duration::from_millis(33));
                }
                let r = Rect::from_min_size(area.min + Vec2::new(0.0, at), Vec2::new(w, 56.0));
                if !ui.is_rect_visible(r) {
                    continue;
                }
                ui.painter().rect_filled(r, cr(10.0), t.surface);
                ui.painter().rect_stroke(r, cr(10.0), Stroke::new(1.0, t.stroke), StrokeKind::Inside);
                let cy = r.center().y;
                let icon = Rect::from_center_size(Pos2::new(r.left() + 30.0, cy), Vec2::splat(28.0));
                let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
                match e.file.as_ref().and_then(|f| self.procs.icon_for(&ctx, f, &mut icons)) {
                    Some(tex) => {
                        ui.painter().image(tex.id(), icon, uv, Color32::WHITE);
                    }
                    None => super::lucide::draw(ui.painter(), Lu::AppWindow, icon.shrink(3.0), t.text_faint),
                }

                let tgl = Rect::from_center_size(Pos2::new(r.right() - 36.0, cy), Vec2::new(44.0, 26.0));
                let who = who(e);
                let who_r = ui.painter().text(Pos2::new(tgl.left() - 58.0, cy), Align2::RIGHT_CENTER, who, font(12.0), t.text_dim);
                if let Some(f) = &e.file {
                    let b = Rect::from_center_size(Pos2::new(tgl.left() - 26.0, cy), Vec2::splat(28.0));
                    let resp = ui.interact(b, Id::new("startup-file").with((e.source as u8, &e.id)), Sense::click()).on_hover_text("Open file location");
                    if resp.hovered() {
                        ui.painter().rect_filled(b, cr(7.0), t.surface_hi);
                    }
                    super::lucide::draw(ui.painter(), Lu::Folder, b.shrink(6.5), t.text_dim);
                    if resp.clicked() && !demo {
                        super::app::os_open(&f.to_string_lossy(), true);
                    }
                }
                let (x, room) = (r.left() + 56.0, who_r.left() - r.left() - 70.0);
                ui.painter().text(Pos2::new(x, cy - 9.0), Align2::LEFT_CENTER, widgets::truncate(ui.painter(), &e.name, &bold(14.0), room), bold(14.0), if e.enabled { t.text } else { t.text_dim });
                ui.painter().text(Pos2::new(x, cy + 11.0), Align2::LEFT_CENTER, widgets::truncate(ui.painter(), &e.command, &font(12.0), room), font(12.0), t.text_faint);

                let busy = self.startup.job.as_ref().is_some_and(|j| j.0 .0 == e.source && j.0 .1 == e.id);
                let mut v = e.enabled != busy;
                let locked = e.locked || blocked || self.startup.job.is_some();
                ui.add_enabled_ui(!locked, |ui| {
                    let resp = widgets::toggle(ui, tgl, Id::new("startup-on").with((e.source as u8, &e.id)), &mut v, &t);
                    if resp.changed() && !locked {
                        change = Some((e.clone(), v));
                    } else if e.source.everyone() {
                        resp.on_hover_text("Needs administrator permission");
                    }
                });
                if e.locked {
                    ui.painter().rect_filled(tgl, cr(13.0), with_alpha(t.surface, 0.6));
                }
            }
        });
        if let Some((e, on)) = change {
            if demo {
                if let Some(x) = self.startup.entries.iter_mut().find(|x| x.id == e.id) {
                    x.enabled = on;
                }
                return;
            }
            let (tx, rx) = mpsc::channel();
            self.startup.job = Some(((e.source, e.id.clone()), rx));
            std::thread::spawn(move || {
                let result = crate::startup::set(e.source, &e.id, on);
                let _ = tx.send((e.name, result));
                ctx.request_repaint();
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sorts_the_list() {
        for (order, text) in Order::SAVED {
            assert!(Order::saved(text) == order && order.save_as() == text);
        }
        assert!(Order::saved("?") == Order::Name);
        let entry = |name: &str, enabled, source| Entry { name: name.into(), command: String::new(), file: None, source, id: name.into(), enabled, locked: false };
        let mut l = vec![entry("c", true, Source::User), entry("B", false, Source::Store), entry("a", false, Source::Machine), entry("d", true, Source::User)];
        let mut names = |order, reverse| {
            arrange(&mut l, order, reverse);
            l.iter().map(|e| e.name.clone()).collect::<String>()
        };
        assert_eq!(names(Order::Name, false), "aBcd");
        assert_eq!(names(Order::Name, true), "dcBa");
        assert_eq!(names(Order::On, false), "cdaB");
        assert_eq!(names(Order::On, true), "aBcd");
        assert_eq!(names(Order::Who, false), "acdB");
    }
}
