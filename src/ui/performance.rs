//! Performance tab: every processor, drive, network adapter and GPU on its own, with its history.

use super::app::App;
use super::lucide::Lu;
use super::procs::{Device, Series, HEADER_H};
use super::theme::{with_alpha, Theme};
use super::widgets::{self, bold, cr, font};
use crate::tree::fmt_size;
use eframe::egui::{self, Align2, Color32, Id, Mesh, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Ui, Vec2};
use std::time::Instant;

const SIDE: f32 = 250.0;

fn ago(secs: f32) -> String {
    let s = secs.round().max(0.0) as u64;
    if s < 60 { format!("{s}s ago") } else { format!("{}m {}s ago", s / 60, s % 60) }
}

fn color(s: &Series, t: &Theme) -> Color32 {
    match s {
        Series::Cpu | Series::Net(_) => t.accent,
        Series::Mem => t.danger,
        Series::Disk(_) => t.accent2,
        Series::Gpu(_) => t.ok,
    }
}

/// Where a graph's lines go: from its left edge to a little short of its right one.
pub(super) fn plot(chart: Rect) -> Rect {
    chart.with_max_x(chart.right() - (chart.width() * 0.06).min(32.0))
}

/// The seconds a graph covers: no more than has been recorded, so the lines always start at the left edge.
fn shown_span(data: &[(f32, [f32; 2])], chosen: f32) -> f32 {
    data.first().map_or(chosen, |d| d.0.clamp(0.1, chosen))
}

/// Ends a left-to-right line at `x`, part way along the segment that crosses it.
/// Clipping there instead slices a steep segment into a long slanted tip.
fn end_at(pts: &mut Vec<Pos2>, x: f32) {
    let Some(i) = pts.iter().position(|p| p.x > x) else { return };
    let cut = (i > 0).then(|| pts[i - 1] + (pts[i] - pts[i - 1]) * ((x - pts[i - 1].x) / (pts[i].x - pts[i - 1].x)));
    pts.truncate(i);
    pts.extend(cut);
}

/// Filled lines over a time axis, newest at the right end of `plot(chart)`. A pause (longer than
/// `gap` seconds between readings) leaves a hole.
fn lines(ui: &Ui, chart: Rect, data: &[(f32, [f32; 2])], span: f32, gap: f32, top: f32, colors: &[Color32]) {
    let chart = plot(chart);
    let painter = ui.painter().with_clip_rect(chart.with_max_x(chart.right() + 2.0).intersect(ui.clip_rect()));
    let at = |secs: f32, v: f32| Pos2::new(chart.right() - secs / span * chart.width(), chart.bottom() - (v / top).clamp(0.0, 1.0) * chart.height());
    for run in data.chunk_by(|a, b| a.0 - b.0 < gap) {
        for (which, color) in colors.iter().enumerate() {
            let mut pts: Vec<Pos2> = run.iter().map(|d| at(d.0, d.1[which])).collect();
            end_at(&mut pts, chart.right());
            let mut area = Mesh::default();
            for (i, p) in pts.iter().enumerate() {
                area.colored_vertex(*p, with_alpha(*color, 0.14));
                area.colored_vertex(Pos2::new(p.x, chart.bottom()), with_alpha(*color, 0.14));
                if i > 0 {
                    let v = i as u32 * 2;
                    area.add_triangle(v - 2, v - 1, v);
                    area.add_triangle(v - 1, v, v + 1);
                }
            }
            painter.add(Shape::mesh(area));
            painter.add(Shape::line(pts, Stroke::new(1.6, *color)));
        }
    }
}

impl App {
    pub fn performance_ui(&mut self, ui: &mut Ui, screen: Rect) {
        let t = self.theme.clone();
        self.procs.read_hardware();
        // the temperature, if it was asked for before; with administrator
        // rights already there is no prompt, so always
        #[cfg(windows)]
        if (self.settings.show_cpu_temp || crate::taskmgr::is_elevated()) && self.procs.can_ask_temperature() && matches!(self.procs.temps.state(), crate::cputemp::State::Off) {
            self.procs.temps.start();
        }
        let devices = self.procs.devices();
        // a drive or adapter that has gone: back to the processor
        if !devices.iter().any(|d| d.series == self.procs.perf) {
            self.procs.perf = Series::Cpu;
        }
        if self.procs.perf_below.as_ref().is_some_and(|s| !devices.iter().any(|d| d.series == *s)) {
            self.procs.perf_below = None;
        }
        let (edge, late) = self.procs.graph_edge();
        let gap = (self.procs.interval_ms as f32 / 250.0).max(10.0);

        // ---- the list on the left
        let side = Rect::from_min_max(Pos2::new(screen.left() + 12.0, screen.top() + HEADER_H + 12.0), Pos2::new(screen.left() + 12.0 + SIDE, screen.bottom() - 12.0));
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(side));
        child.spacing_mut().item_spacing.y = 6.0;
        egui::ScrollArea::vertical().id_salt("perf-list").auto_shrink([false, false]).show(&mut child, |ui| {
            for d in &devices {
                let (r, resp) = ui.allocate_exact_size(Vec2::new(side.width() - 10.0, 58.0), Sense::click());
                let active = d.series == self.procs.perf;
                let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                // the button in the corner: this one too, under the chosen graph
                let below = self.procs.perf_below.as_ref() == Some(&d.series);
                let split = Rect::from_min_size(Pos2::new(r.right() - 28.0, r.top() + 6.0), Vec2::splat(22.0));
                let can_split = !active && (below || ui.rect_contains_pointer(r));
                let split_resp = can_split.then(|| ui.interact(split, Id::new("perf-split").with(&d.title), Sense::click()).on_hover_text(if below { "Close the lower graph" } else { "Split: show this one below" }));
                if split_resp.as_ref().is_some_and(|s| s.clicked()) {
                    self.procs.perf_below = (!below).then(|| d.series.clone());
                } else if resp.clicked() {
                    // picking the lower one for the top swaps them
                    if below {
                        self.procs.perf_below = Some(self.procs.perf.clone());
                    }
                    self.procs.perf = d.series.clone();
                }
                if !ui.is_rect_visible(r) {
                    continue;
                }
                let p = ui.painter();
                p.rect_filled(r, cr(10.0), if active { t.surface_hi } else if resp.hovered() { with_alpha(t.surface_hi, 0.6) } else { t.surface });
                p.rect_stroke(r, cr(10.0), Stroke::new(1.0, if active { color(&d.series, &t) } else { t.stroke }), StrokeKind::Inside);
                let graph = Rect::from_min_size(r.min + Vec2::new(8.0, 9.0), Vec2::new(56.0, 40.0));
                p.rect_stroke(graph, cr(3.0), Stroke::new(1.0, with_alpha(color(&d.series, &t), 0.5)), StrokeKind::Inside);
                let data = self.procs.history(&d.series, 60.0, edge);
                let c = color(&d.series, &t);
                let top = self.procs.scale(&d.series, &data);
                lines(ui, graph, &data, shown_span(&data, 60.0), gap, top, &[c]);
                let p = ui.painter();
                let x = graph.right() + 10.0;
                let title = widgets::truncate(p, &d.title, &bold(13.0), r.right() - x - 32.0);
                if title != d.title {
                    resp.clone().on_hover_text(&d.title);
                }
                p.text(Pos2::new(x, r.top() + 20.0), Align2::LEFT_CENTER, title, bold(13.0), t.text);
                p.text(Pos2::new(x, r.top() + 39.0), Align2::LEFT_CENTER, widgets::truncate(p, &d.value, &font(11.5), r.right() - x - 8.0), font(11.5), t.text_dim);
                if can_split {
                    let ink = if below { color(&d.series, &t) } else { t.text_dim };
                    super::lucide::draw(p, Lu::Rows, split.shrink(4.0), ink);
                }
            }
        });

        // ---- the chosen one, or two on top of each other
        let rect = Rect::from_min_max(Pos2::new(side.right() + 14.0, side.top()), Pos2::new(screen.right() - 16.0, screen.bottom() - 12.0));
        let below = self.procs.perf_below.clone().and_then(|s| devices.iter().find(|d| d.series == s));
        let Some(d) = devices.iter().find(|d| d.series == self.procs.perf) else { return };
        let mut top_pane = rect;
        if below.is_some() {
            top_pane.max.y = rect.center().y - 8.0;
        }
        let cy = rect.top() + 14.0;
        // only ranges there is history for; the chosen one comes back once there is
        let offered = super::procs::ranges(self.procs.recorded());
        let minutes = offered.clone().filter(|m| *m <= self.procs.graph_min).max().unwrap_or(2);
        for (i, m) in offered.rev().enumerate() {
            let r = Rect::from_min_size(Pos2::new(rect.right() - 60.0 - i as f32 * 66.0, cy - 14.0), Vec2::new(60.0, 28.0));
            let label = if m == 60 { "1 hour".to_string() } else { format!("{m} min") };
            if super::procs::pill(ui, r, Id::new("perf-min").with(m), &label, &t, minutes == m).clicked() {
                self.procs.graph_min = m;
            }
        }
        self.perf_pane(ui, top_pane, d, minutes, (edge, late, gap));
        if let Some(d) = below {
            let lower = rect.with_min_y(rect.center().y + 8.0);
            ui.painter().line_segment([Pos2::new(rect.left(), rect.center().y), Pos2::new(rect.right(), rect.center().y)], Stroke::new(1.0, t.stroke));
            let x = Rect::from_min_size(Pos2::new(lower.right() - 28.0, lower.top()), Vec2::splat(28.0));
            let resp = ui.interact(x, Id::new("perf-unsplit"), Sense::click()).on_hover_text("Close this graph");
            if resp.hovered() {
                ui.painter().rect_filled(x, cr(7.0), t.surface_hi);
            }
            super::lucide::draw(ui.painter(), Lu::X, x.shrink(7.0), t.text_dim);
            if resp.clicked() {
                self.procs.perf_below = None;
            }
            self.perf_pane(ui, lower, d, minutes, (edge, late, gap));
        }
    }

    /// One graph with its name above and its figures below.
    fn perf_pane(&mut self, ui: &mut Ui, rect: Rect, d: &Device, minutes: u64, (edge, late, gap): (Instant, f32, f32)) {
        let t = self.theme.clone();
        let series = d.series.clone();
        ui.painter().text(Pos2::new(rect.left(), rect.top() + 14.0), Align2::LEFT_CENTER, &d.title, bold(20.0), t.text);
        let name = widgets::truncate(ui.painter(), &d.name, &font(12.5), rect.width());
        let cut = name != d.name;
        let drawn = ui.painter().text(Pos2::new(rect.left(), rect.top() + 40.0), Align2::LEFT_CENTER, name, font(12.5), t.text_dim);
        if cut {
            ui.interact(drawn, Id::new("perf-name").with(&d.title), Sense::hover()).on_hover_text(&d.name);
        }

        let chosen = minutes as f32 * 60.0;
        let data = self.procs.history(&series, chosen, edge);
        let span = shown_span(&data, chosen);
        let (two, percent) = (matches!(series, Series::Net(_) | Series::Disk(_)), matches!(series, Series::Cpu | Series::Mem | Series::Gpu(_)));
        let top = self.procs.scale(&series, &data);
        let show = |v: f32| if percent { format!("{v:.1}%") } else { format!("{}/s", fmt_size(v as u64)) };
        let c = color(&series, &t);
        let mut facts = self.procs.facts(&series);
        // a short pane keeps the graph, and only the first rows of figures
        facts.truncate(((rect.height() - 94.0 - 90.0) / 46.0).max(0.0) as usize * 4);
        let facts_h = facts.len().div_ceil(4) as f32 * 46.0;
        let chart = Rect::from_min_max(Pos2::new(rect.left(), rect.top() + 60.0), Pos2::new(rect.right() - 74.0, (rect.bottom() - facts_h - 34.0).max(rect.top() + 110.0)));
        ui.painter().rect_filled(chart, cr(6.0), with_alpha(t.surface, 0.6));
        for i in 0..=4 {
            let v = top * i as f32 / 4.0;
            let y = chart.bottom() - i as f32 / 4.0 * chart.height();
            ui.painter().line_segment([Pos2::new(chart.left(), y), Pos2::new(chart.right(), y)], Stroke::new(1.0, with_alpha(t.stroke, 0.7)));
            ui.painter().text(Pos2::new(chart.right() + 8.0, y), Align2::LEFT_CENTER, if percent { format!("{v:.0}%") } else { show(v) }, font(11.0), t.text_faint);
        }
        lines(ui, chart, &data, span, gap, top, &[c, t.warn][..if two { 2 } else { 1 }]);
        ui.painter().text(Pos2::new(chart.left(), chart.bottom() + 12.0), Align2::LEFT_CENTER, ago(span + late), font(11.0), t.text_faint);
        let drawn = plot(chart);
        ui.painter().text(Pos2::new(drawn.right(), chart.bottom() + 12.0), Align2::RIGHT_CENTER, "Now", font(11.0), t.text_faint);
        if data.len() < 2 {
            ui.painter().text(chart.center(), Align2::CENTER_CENTER, "Collecting history…", font(13.0), t.text_faint);
        }

        // 30 frames a second: slower looks choppy even when a line moves only a
        // pixel or two, and 60 costs three times as much. Only while on this tab.
        if !self.procs.paused {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(33));
        }

        // the reading under the mouse
        if let Some(p) = ui.input(|i| i.pointer.hover_pos()).filter(|p| chart.contains(*p)) {
            let secs = (drawn.right() - p.x) / drawn.width() * span;
            let near = data.iter().filter(|d| (0.0..=span).contains(&d.0)).min_by(|a, b| (a.0 - secs).abs().total_cmp(&(b.0 - secs).abs())).filter(|d| (d.0 - secs).abs() < (span / 60.0).max(3.0));
            if let Some((at, v)) = near {
                let x = drawn.right() - at / span * drawn.width();
                ui.painter().line_segment([Pos2::new(x, chart.top()), Pos2::new(x, chart.bottom())], Stroke::new(1.0, t.text_faint));
                let text = match &series {
                    Series::Net(_) => format!("↓ {}   ↑ {}   ·   {}", show(v[0]), show(v[1]), ago(*at + late)),
                    Series::Disk(_) => format!("Read {}   Write {}   ·   {}", show(v[0]), show(v[1]), ago(*at + late)),
                    _ => format!("{}   ·   {}", show(v[0]), ago(*at + late)),
                };
                let g = ui.painter().layout_no_wrap(text, font(12.5), t.text);
                let w = g.size().x + 20.0;
                let tip = Rect::from_min_size(Pos2::new((x - w / 2.0).min(chart.right() - w).max(chart.left()), chart.top() + 6.0), Vec2::new(w, 28.0));
                ui.painter().rect_filled(tip, cr(7.0), t.surface_hi);
                ui.painter().rect_stroke(tip, cr(7.0), Stroke::new(1.0, t.stroke), StrokeKind::Inside);
                ui.painter().galley(tip.min + Vec2::new(10.0, 14.0 - g.size().y / 2.0), g, t.text);
            }
        }

        // ---- figures below
        let col = rect.width() / 4.0;
        for (i, (label, value)) in facts.iter().enumerate() {
            let at = Pos2::new(rect.left() + (i % 4) as f32 * col, chart.bottom() + 36.0 + (i / 4) as f32 * 46.0);
            ui.painter().text(at, Align2::LEFT_CENTER, *label, font(11.5), t.text_dim);
            // the processor's temperature takes a driver and permission: on request
            if value.is_empty() {
                use crate::cputemp::State;
                let b = Rect::from_min_size(at + Vec2::new(0.0, 8.0), Vec2::new(90.0, 24.0));
                let (text, tip) = match self.procs.temps.state() {
                    State::Off => ("Show", "Needs administrator permission. Uses the PawnIO driver.".to_string()),
                    State::Failed(e) => ("Try again", e),
                    State::Asking => ("Waiting…", "Approve the Windows prompt. It may be flashing on the taskbar.".to_string()),
                    State::On(_) => ("Reading…", "The first reading is on its way.".to_string()),
                };
                if super::procs::pill(ui, b, Id::new("perf-temps"), text, &t, false).on_hover_text(tip).clicked() && matches!(text, "Show" | "Try again") {
                    self.procs.temps.start();
                    self.settings.show_cpu_temp = true;
                    self.settings.save();
                }
                continue;
            }
            let shown = widgets::truncate(ui.painter(), value, &bold(15.0), col - 10.0);
            let cut = shown != *value;
            let drawn = ui.painter().text(at + Vec2::new(0.0, 19.0), Align2::LEFT_CENTER, shown, bold(15.0), t.text);
            // cut off: the whole of it on hover
            if cut {
                ui.interact(drawn, Id::new("perf-fact").with((&d.title, *label)), Sense::hover()).on_hover_text(value);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_ends_on_the_edge() {
        let mut pts = vec![Pos2::new(0.0, 10.0), Pos2::new(8.0, 10.0), Pos2::new(12.0, 90.0), Pos2::new(20.0, 0.0)];
        end_at(&mut pts, 10.0);
        assert_eq!(pts, [Pos2::new(0.0, 10.0), Pos2::new(8.0, 10.0), Pos2::new(10.0, 50.0)]);
        end_at(&mut pts, -1.0);
        assert!(pts.is_empty());
    }

    #[test]
    fn ranges_appear_with_the_history() {
        let at = |secs| super::super::procs::ranges(secs).collect::<Vec<_>>();
        assert_eq!(at(0.0), [2]);
        assert_eq!(at(310.0), [2, 5]);
        assert_eq!(at(899.0), [2, 5, 15]);
        assert_eq!(at(3599.0), [2, 5, 15, 60]);
    }

    #[test]
    fn a_new_graph_fits_what_there_is() {
        let at = |secs| [(secs, [0.0; 2])];
        assert_eq!(shown_span(&at(-0.5), 300.0), 0.1);
        assert_eq!(shown_span(&at(2.0), 300.0), 2.0);
        assert_eq!(shown_span(&at(45.0), 300.0), 45.0);
        assert_eq!(shown_span(&at(299.0), 120.0), 120.0);
        assert_eq!(shown_span(&[], 120.0), 120.0);
    }
}
