//! A curve one can pull about by its points.

use crate::curve::Curve;
use eframe::egui::{self, Color32, CursorIcon, Pos2, Sense, Stroke, Vec2, pos2};

/// How near the pointer must be to a point to take hold of it.
const REACH: f32 = 9.0;

/// Draw `curve` and let it be changed: a click on the line puts a point in,
/// a double-click or a right-click on one takes it out, and a click with Ctrl
/// makes a corner of it, or a smooth point again. `behind` draws what lies
/// under the line, and is told where things are.
pub fn curve_edit(
    ui: &mut egui::Ui,
    salt: &str,
    curve: &mut Curve,
    size: Vec2,
    color: Color32,
    behind: impl FnOnce(&egui::Painter, egui::Rect),
) -> egui::Response {
    let id = ui.scope_id().with(salt);
    let (rect, mut resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
    let inner = rect.shrink(5.0);
    let at = |p: [f32; 2]| pos2(inner.left() + p[0] * inner.width(), inner.bottom() - p[1] * inner.height());
    let back = |p: Pos2| [(p.x - inner.left()) / inner.width(), (inner.bottom() - p.y) / inner.height()];
    let near = |p: Pos2, c: &Curve| {
        let d = c.points().iter().enumerate().map(|(i, q)| (i, at(*q).distance(p)));
        d.min_by(|a, b| a.1.total_cmp(&b.1)).filter(|(_, d)| *d <= REACH).map(|(i, _)| i)
    };

    let mut held: Option<usize> = ui.data(|d| d.get_temp(id));
    let pointer = resp.interact_pointer_pos().or(resp.hover_pos());
    let (pressed, corner) = ui.input(|i| (i.pointer.primary_pressed(), i.modifiers.command));
    if resp.contains_pointer()
        && pressed
        && let Some(p) = pointer
    {
        held = near(p, curve);
        if let Some(i) = held.filter(|_| corner) {
            let next = curve.cornered(i);
            if next != *curve {
                *curve = next;
                resp.mark_changed();
            }
        } else if held.is_none() {
            let [x, y] = back(p).map(|v| v.clamp(0.0, 1.0));
            // Only near the line, so that a stray click changes nothing.
            if (at([x, curve.at(x)]).y - p.y).abs() < REACH * 2.0
                && let Some((with, i)) = curve.with([x, y])
            {
                *curve = if corner { with.cornered(i) } else { with };
                held = Some(i);
                resp.mark_changed();
            }
        }
    } else if resp.dragged()
        && resp.drag_delta() != Vec2::ZERO
        && let (Some(i), Some(p)) = (held, pointer)
        && i < curve.points().len()
    {
        let next = curve.moved(i, back(p));
        if next != *curve {
            *curve = next;
            resp.mark_changed();
        }
    }
    if (resp.double_clicked() && !corner || resp.secondary_clicked())
        && let Some(i) = pointer.and_then(|p| near(p, curve))
        && curve.points().len() > 2
    {
        *curve = curve.without(i);
        held = None;
        resp.mark_changed();
    }
    if !ui.input(|i| i.pointer.primary_down()) {
        held = None;
    }
    ui.data_mut(|d| match held {
        Some(i) => drop(d.insert_temp(id, i)),
        None => d.remove::<usize>(id),
    });
    let over = held.or_else(|| resp.hover_pos().and_then(|p| near(p, curve)));
    if over.is_some() {
        ui.set_cursor_icon(if held.is_some() { CursorIcon::Grabbing } else { CursorIcon::Grab });
    }

    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 3.0, Color32::from_gray(24));
    behind(&painter, inner);
    let faint = Stroke::new(1.0, Color32::from_white_alpha(22));
    for i in 0..=4 {
        let v = i as f32 / 4.0;
        painter.line_segment([at([v, 0.0]), at([v, 1.0])], faint);
        painter.line_segment([at([0.0, v]), at([1.0, v])], faint);
    }
    let n = (inner.width() / 2.0).max(8.0) as usize;
    let line: Vec<Pos2> = (0..=n).map(|i| i as f32 / n as f32).map(|x| at([x, curve.at(x)])).collect();
    painter.add(egui::Shape::line(line, Stroke::new(1.5, color)));
    for (i, p) in curve.points().iter().enumerate() {
        let r = if over == Some(i) { 4.5 } else { 3.5 };
        let (dark, edge) = (Color32::from_gray(24), Stroke::new(1.5, color));
        if curve.is_corner(i) {
            painter.rect(egui::Rect::from_center_size(at(*p), Vec2::splat(r * 1.8)), 0.0, dark, edge, egui::StrokeKind::Middle);
        } else {
            painter.circle(at(*p), r, dark, edge);
        }
    }
    resp
}
