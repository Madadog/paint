//! A view onto a document: where it is scrolled to, how far it is zoomed,
//! rotated or mirrored, and how to draw it.
//!
//! Several views can show the same document at once, each with its own
//! transform. Rotating or mirroring a view changes nothing in the image.

use crate::document::DocId;
use crate::projection::{Lod, Projection, Quad};
use crate::selection::Selection;
use crate::tiles::IRect;
use eframe::egui::{self, Color32, Mesh, Pos2, Rect, Shape, Stroke, TextureId, Vec2, pos2, vec2};

pub type ViewId = u64;

pub const MIN_ZOOM: f32 = 1.0 / 64.0;
pub const MAX_ZOOM: f32 = 64.0;

/// The mapping between document pixels and screen points for one frame.
#[derive(Clone, Copy, Debug)]
pub struct ViewTransform {
    /// Screen position of the middle of the canvas area.
    pub origin: Pos2,
    /// Document position shown there.
    pub center: Vec2,
    pub zoom: f32,
    cos: f32,
    sin: f32,
    flip: f32,
}

impl ViewTransform {
    #[inline]
    pub fn doc_to_screen(&self, p: Vec2) -> Pos2 {
        let d = (p - self.center) * self.zoom;
        let x = d.x * self.flip;
        self.origin + vec2(x * self.cos - d.y * self.sin, x * self.sin + d.y * self.cos)
    }

    #[inline]
    pub fn screen_to_doc(&self, p: Pos2) -> Vec2 {
        let v = p - self.origin;
        let x = (v.x * self.cos + v.y * self.sin) * self.flip;
        let y = -v.x * self.sin + v.y * self.cos;
        self.center + vec2(x, y) / self.zoom
    }

    /// A screen-space direction as a document-space direction (unit length preserved).
    #[inline]
    pub fn screen_dir_to_doc(&self, v: Vec2) -> Vec2 {
        vec2((v.x * self.cos + v.y * self.sin) * self.flip, -v.x * self.sin + v.y * self.cos)
    }
}

pub struct View {
    pub id: ViewId,
    pub doc: DocId,
    /// Document position at the middle of the view.
    pub center: Vec2,
    /// Screen points per document pixel.
    pub zoom: f32,
    /// Radians, clockwise on screen.
    pub rotation: f32,
    pub mirror: bool,
    /// Keep the whole image fitted to the window as the window changes,
    /// until the user zooms or scrolls by hand.
    pub auto_fit: bool,
    /// Largest zoom that fitting may choose (new views do not blow small
    /// images up past 1:1).
    pub fit_cap: f32,
    /// Fitting shows each pixel of a small image as a square of a whole
    /// number of points.
    pub whole: bool,
    /// Cleared when the user closes the window.
    pub open: bool,
    pub maximized: bool,
    /// Window geometry to impose for the next few frames (tile, cascade…).
    pub place: Option<(Rect, u8)>,
    /// Where the window was before it was maximised.
    pub restore: Option<Rect>,
    /// The window's outer rectangle as last laid out.
    pub window_rect: Rect,
    /// The canvas area as last laid out.
    pub canvas_rect: Rect,
    /// Document position under the pointer, when it is over this view.
    pub hover: Option<Vec2>,
    /// Distinguishes several views of one document: "name:2".
    pub ordinal: u32,
}

impl View {
    pub fn new(id: ViewId, doc: DocId, doc_size: Vec2, ordinal: u32) -> Self {
        Self {
            id,
            doc,
            center: doc_size * 0.5,
            zoom: 1.0,
            rotation: 0.0,
            mirror: false,
            auto_fit: true,
            fit_cap: 1.0,
            whole: false,
            open: true,
            maximized: false,
            place: None,
            restore: None,
            window_rect: Rect::NOTHING,
            canvas_rect: Rect::NOTHING,
            hover: None,
            ordinal,
        }
    }

    /// The egui id of this view's window.
    pub fn window_id(&self) -> egui::Id {
        egui::Id::unique(("specks-view", self.id))
    }

    pub fn layer_id(&self) -> egui::LayerId {
        egui::LayerId::new(egui::Order::Middle, self.window_id())
    }

    pub fn transform(&self, canvas: Rect) -> ViewTransform {
        let (sin, cos) = self.rotation.sin_cos();
        ViewTransform {
            origin: canvas.center(),
            center: self.center,
            zoom: self.zoom,
            cos,
            sin,
            flip: if self.mirror { -1.0 } else { 1.0 },
        }
    }

    pub fn set_zoom(&mut self, zoom: f32) {
        self.zoom = zoom.clamp(MIN_ZOOM, MAX_ZOOM);
    }

    /// Scale by `factor`, keeping the document point under `anchor` still.
    pub fn zoom_about(&mut self, canvas: Rect, anchor: Pos2, factor: f32) {
        let before = self.transform(canvas).screen_to_doc(anchor);
        self.set_zoom(self.zoom * factor);
        let after = self.transform(canvas).screen_to_doc(anchor);
        self.center += before - after;
        self.auto_fit = false;
    }

    /// Step to the next "round" zoom level up or down, about `anchor`.
    pub fn zoom_step(&mut self, canvas: Rect, anchor: Pos2, up: bool) {
        const STEPS: [f32; 21] = [
            1.0 / 64.0,
            1.0 / 32.0,
            1.0 / 16.0,
            1.0 / 12.0,
            0.125,
            1.0 / 6.0,
            0.25,
            1.0 / 3.0,
            0.5,
            2.0 / 3.0,
            1.0,
            1.5,
            2.0,
            3.0,
            4.0,
            6.0,
            8.0,
            12.0,
            16.0,
            32.0,
            64.0,
        ];
        let target = if up {
            STEPS.iter().copied().find(|&s| s > self.zoom * 1.001).unwrap_or(MAX_ZOOM)
        } else {
            STEPS.iter().rev().copied().find(|&s| s < self.zoom * 0.999).unwrap_or(MIN_ZOOM)
        };
        self.zoom_about(canvas, anchor, target / self.zoom);
    }

    /// Turn the view by `delta` radians about `anchor`.
    pub fn rotate_about(&mut self, canvas: Rect, anchor: Pos2, delta: f32) {
        let before = self.transform(canvas).screen_to_doc(anchor);
        self.rotation = wrap_angle(self.rotation + delta);
        let after = self.transform(canvas).screen_to_doc(anchor);
        self.center += before - after;
        self.auto_fit = false;
    }

    /// Flip the view left-to-right about the middle of the canvas area.
    pub fn toggle_mirror(&mut self) {
        self.mirror = !self.mirror;
        // Keep the picture turned the same way round on screen.
        self.rotation = wrap_angle(-self.rotation);
    }

    /// Scroll by a screen-space distance (content follows the pointer).
    pub fn pan(&mut self, canvas: Rect, delta: Vec2) {
        let d = self.transform(canvas).screen_dir_to_doc(delta) / self.zoom;
        self.center -= d;
        self.auto_fit = false;
    }

    /// Show the whole document, as large as fits.
    pub fn fit(&mut self, canvas: Rect, doc_size: Vec2) {
        let (s, c) = self.rotation.sin_cos();
        // Screen-space bounding box of the rotated document at zoom 1.
        let bw = doc_size.x * c.abs() + doc_size.y * s.abs();
        let bh = doc_size.x * s.abs() + doc_size.y * c.abs();
        let margin = 16.0;
        let avail = (canvas.size() - Vec2::splat(margin * 2.0)).max(Vec2::splat(16.0));
        let zoom = (avail.x / bw.max(1.0)).min(avail.y / bh.max(1.0)).min(self.fit_cap);
        self.set_zoom(if self.whole && zoom > 1.0 { zoom.floor() } else { zoom });
        self.center = doc_size * 0.5;
    }

    /// Show the document at 1:1: one image pixel per screen pixel.
    pub fn actual_size(&mut self, canvas: Rect, pixels_per_point: f32) {
        let anchor = canvas.center();
        self.zoom_about(canvas, anchor, (1.0 / pixels_per_point) / self.zoom);
    }

    /// Stop the document being scrolled entirely out of sight.
    pub fn keep_in_reach(&mut self, doc_size: Vec2) {
        self.center = self.center.clamp(Vec2::ZERO, doc_size);
    }

    /// The part of the document that can be seen through `canvas`.
    pub fn visible_doc_rect(&self, canvas: Rect, bounds: IRect) -> IRect {
        let t = self.transform(canvas);
        let corners = [canvas.left_top(), canvas.right_top(), canvas.right_bottom(), canvas.left_bottom()].map(|p| t.screen_to_doc(p));
        let (mut lo, mut hi) = (corners[0], corners[0]);
        for c in &corners[1..] {
            lo = lo.min(*c);
            hi = hi.max(*c);
        }
        IRect::new(lo.x.floor() as i32 - 1, lo.y.floor() as i32 - 1, hi.x.ceil() as i32 + 1, hi.y.ceil() as i32 + 1).intersect(bounds)
    }
}

/// Wrap to `-π..=π`, snapping tiny values to exactly zero so that an
/// unrotated view takes the fast, crisp paths.
pub fn wrap_angle(a: f32) -> f32 {
    use std::f32::consts::{PI, TAU};
    let a = (a + PI).rem_euclid(TAU) - PI;
    if a.abs() < 1e-4 { 0.0 } else { a }
}

// --------------------------------------------------------------- drawing

pub struct CanvasStyle {
    pub backdrop: Color32,
    pub checker: TextureId,
    /// Size of one checker square in points.
    pub checker_size: f32,
    pub pixel_grid: bool,
    /// Show the image over again next to itself, across and down.
    pub wrap: [bool; 2],
}

/// The most times the image is shown over again on each side of itself.
const REPEATS: i32 = 6;

/// Make the 2×2 texture the transparency checkerboard is tiled from.
pub fn checker_texture(ctx: &egui::Context) -> egui::TextureHandle {
    let (a, b) = (Color32::from_gray(204), Color32::from_gray(153));
    let image = egui::ColorImage::new([2, 2], vec![a, b, b, a]);
    let options = egui::TextureOptions {
        magnification: egui::TextureFilter::Nearest,
        minification: egui::TextureFilter::Nearest,
        wrap_mode: egui::TextureWrapMode::Repeat,
        mipmap_mode: None,
    };
    ctx.load_texture("specks-checker", image, options)
}

/// A piece of a texture on a quadrilateral, its corners going round from
/// the top left.
pub fn textured_quad(texture: TextureId, corners: [Pos2; 4], uv: Rect, tint: Color32) -> Shape {
    let mut mesh = quad_mesh(texture, corners, [uv.left_top(), uv.right_top(), uv.right_bottom(), uv.left_bottom()]);
    for v in &mut mesh.vertices {
        v.color = tint;
    }
    Shape::mesh(mesh)
}

fn quad_mesh(texture: TextureId, corners: [Pos2; 4], uvs: [Pos2; 4]) -> Mesh {
    let mut mesh = Mesh::with_texture(texture);
    for (pos, uv) in corners.into_iter().zip(uvs) {
        mesh.vertices.push(egui::epaint::Vertex { pos, uv, color: Color32::WHITE });
    }
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    mesh
}

/// Draw the document as seen through `view` into `canvas`.
///
/// Returns false if some tiles could not be brought up to date within the
/// time budget, in which case another frame should follow.
#[allow(clippy::too_many_arguments)]
pub fn paint_canvas(
    painter: &egui::Painter,
    canvas: Rect,
    view: &View,
    doc: &crate::document::Document,
    proj: &mut Projection,
    style: &CanvasStyle,
    frame: u64,
    deadline: std::time::Instant,
    quads: &mut Vec<Quad>,
) -> bool {
    let ctx = painter.ctx();
    let ppp = ctx.pixels_per_point();
    let t = view.transform(canvas);
    let (w, h) = (doc.width() as f32, doc.height() as f32);
    painter.rect_filled(canvas, 0.0, style.backdrop);

    // Snap the image to the pixel grid when it is not rotated, so that 1:1
    // viewing is exact and tile edges fall on pixel boundaries.
    let snap = |p: Pos2| if view.rotation == 0.0 { pos2((p.x * ppp).round() / ppp, (p.y * ppp).round() / ppp) } else { p };
    let place = |x: f32, y: f32| snap(t.doc_to_screen(vec2(x, y)));
    let outline = [place(0.0, 0.0), place(w, 0.0), place(w, h), place(0.0, h)];

    // A soft shadow lifts the page off the backdrop.
    for (grow, alpha) in [(3.0, 18), (2.0, 28), (1.0, 40)] {
        let c = outline.iter().fold(Vec2::ZERO, |a, p| a + p.to_vec2()) / 4.0;
        let pts: Vec<Pos2> = outline
            .iter()
            .map(|p| {
                let d = *p - c.to_pos2();
                *p + d.normalized() * grow * std::f32::consts::SQRT_2
            })
            .collect();
        painter.add(Shape::convex_polygon(pts, Color32::from_black_alpha(alpha), Stroke::NONE));
    }

    // Transparency checkerboard, fixed to the screen so it does not swim
    // when the image is rotated.
    let period = style.checker_size * 2.0;
    let checker_uv = outline.map(|p| pos2(p.x / period, p.y / period));
    painter.add(Shape::mesh(quad_mesh(style.checker, outline, checker_uv)));

    // The image itself.
    let lod = Lod::for_scale(view.zoom * ppp);
    let visible = view.visible_doc_rect(canvas, doc.bounds());
    let mut complete = proj.prepare(ctx, doc.source(), lod, visible, frame, deadline);

    // The image over again around it, a little dimmed, for one that is to
    // repeat without a seam.
    if style.wrap != [false; 2] {
        let reach = style.wrap.map(|on| if on { REPEATS } else { 0 });
        let all = doc.bounds();
        for (i, j) in (-reach[1]..=reach[1]).flat_map(|j| (-reach[0]..=reach[0]).map(move |i| (i, j))).filter(|at| *at != (0, 0)) {
            let (dx, dy) = (i * all.x1, j * all.y1);
            let seen = view.visible_doc_rect(canvas, all.translate(dx, dy)).translate(-dx, -dy);
            if seen.is_empty() {
                continue;
            }
            complete &= proj.prepare(ctx, doc.source(), lod, seen, frame, deadline);
            quads.clear();
            proj.quads(lod, seen, quads);
            let (dx, dy) = (dx as f32, dy as f32);
            for q in quads.iter() {
                let [x0, y0, x1, y1] = q.doc;
                let corners = [place(x0 + dx, y0 + dy), place(x1 + dx, y0 + dy), place(x1 + dx, y1 + dy), place(x0 + dx, y1 + dy)];
                let uv = Rect::from_min_max(pos2(q.uv[0], q.uv[1]), pos2(q.uv[2], q.uv[3]));
                painter.add(textured_quad(q.texture, corners, uv, Color32::from_white_alpha(170)));
            }
        }
    }
    quads.clear();
    proj.quads(lod, visible, quads);
    for q in quads.iter() {
        let [x0, y0, x1, y1] = q.doc;
        let [u0, v0, u1, v1] = q.uv;
        let corners = [place(x0, y0), place(x1, y0), place(x1, y1), place(x0, y1)];
        let uvs = [pos2(u0, v0), pos2(u1, v0), pos2(u1, v1), pos2(u0, v1)];
        painter.add(Shape::mesh(quad_mesh(q.texture, corners, uvs)));
    }

    // Pixel grid when zoomed far in.
    if style.pixel_grid && view.zoom * ppp >= 12.0 && !visible.is_empty() {
        let color = Color32::from_rgba_unmultiplied(128, 128, 128, 70);
        let stroke = Stroke::new(1.0 / ppp, color);
        for x in visible.x0..=visible.x1 {
            painter.line_segment([place(x as f32, visible.y0 as f32), place(x as f32, visible.y1 as f32)], stroke);
        }
        for y in visible.y0..=visible.y1 {
            painter.line_segment([place(visible.x0 as f32, y as f32), place(visible.x1 as f32, y as f32)], stroke);
        }
    }
    complete
}

/// Make the texture marching ants are drawn with: one white and one black dash.
pub fn ants_texture(ctx: &egui::Context) -> egui::TextureHandle {
    let (a, b) = (Color32::WHITE, Color32::BLACK);
    let image = egui::ColorImage::new([8, 1], vec![a, a, a, a, b, b, b, b]);
    let options = egui::TextureOptions {
        magnification: egui::TextureFilter::Nearest,
        minification: egui::TextureFilter::Nearest,
        wrap_mode: egui::TextureWrapMode::Repeat,
        mipmap_mode: None,
    };
    ctx.load_texture("specks-ants", image, options)
}

/// Draw the boundary of a selection as "marching ants": a black-and-white
/// dashed line that crawls along as `time` advances. Only the part within
/// `visible` is drawn; `offset` displaces it (a selection being moved).
#[allow(clippy::too_many_arguments)]
pub fn paint_ants(
    painter: &egui::Painter,
    view: &View,
    canvas: Rect,
    selection: &Selection,
    visible: IRect,
    offset: Vec2,
    texture: TextureId,
    time: f64,
) {
    /// Screen points for one white and one black dash together.
    const PERIOD: f32 = 8.0;
    /// Beyond this many pieces (a wand selection of noise, seen from afar)
    /// the rest are left out rather than stalling the interface.
    const LIMIT: usize = 60_000;
    let ppp = painter.pixels_per_point();
    let t = view.transform(canvas);
    // A whole number of physical pixels wide, and centred so as to cover
    // them exactly while the view is not rotated.
    let width_px = ppp.round().max(1.0);
    let half = width_px * 0.5 / ppp;
    let nudge = if width_px as i32 % 2 == 1 { 0.5 } else { 0.0 };
    let snap = |p: Pos2| {
        if view.rotation == 0.0 { pos2(((p.x * ppp).floor() + nudge) / ppp, ((p.y * ppp).floor() + nudge) / ppp) } else { p }
    };
    let phase = (time * 1.25).fract() as f32;
    let mut mesh = Mesh::with_texture(texture);
    selection.outline_in(visible.expand(1), |s| {
        if mesh.vertices.len() >= LIMIT * 4 {
            return;
        }
        let p = vec2(s.x as f32, s.y as f32) + offset;
        let q = p + if s.vertical { vec2(0.0, s.len as f32) } else { vec2(s.len as f32, 0.0) };
        let (a, b) = (snap(t.doc_to_screen(p)), snap(t.doc_to_screen(q)));
        let length = (b - a).length();
        if length < 1e-3 {
            return;
        }
        let n = (b - a).rot90() / length * half;
        // Dashes are placed by position in the image, so that pieces of
        // one straight edge join up.
        let along = if s.vertical { p.y } else { p.x } * view.zoom / PERIOD - phase;
        let u0 = along - along.floor();
        let u1 = u0 + length / PERIOD;
        let i = mesh.vertices.len() as u32;
        for (pos, u, v) in [(a - n, u0, 0.0), (b - n, u1, 0.0), (b + n, u1, 1.0), (a + n, u0, 1.0)] {
            mesh.vertices.push(egui::epaint::Vertex { pos, uv: pos2(u, v), color: Color32::WHITE });
        }
        mesh.indices.extend([i, i + 1, i + 2, i, i + 2, i + 3]);
    });
    if !mesh.is_empty() {
        painter.add(Shape::mesh(mesh));
    }
}

/// Draw a polyline given in document space, as a two-tone line that shows
/// up on any background.
pub fn paint_outline(painter: &egui::Painter, t: &ViewTransform, points: &[Vec2]) {
    if points.len() < 2 {
        return;
    }
    let pts: Vec<Pos2> = points.iter().map(|p| t.doc_to_screen(*p)).collect();
    painter.add(Shape::line(pts.clone(), Stroke::new(2.5, Color32::from_black_alpha(150))));
    painter.add(Shape::line(pts, Stroke::new(1.0, Color32::WHITE)));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn canvas() -> Rect {
        Rect::from_min_size(pos2(100.0, 50.0), vec2(800.0, 600.0))
    }

    fn close(a: Vec2, b: Vec2) -> bool {
        (a - b).length() < 1e-2
    }

    #[test]
    fn transform_round_trips_under_rotation_and_mirror() {
        let mut v = View::new(1, 1, vec2(1000.0, 700.0), 1);
        for (rot, mirror, zoom) in [(0.0, false, 1.0), (0.7, false, 2.5), (-2.1, true, 0.3), (std::f32::consts::PI, true, 8.0)] {
            v.rotation = rot;
            v.mirror = mirror;
            v.zoom = zoom;
            let t = v.transform(canvas());
            for p in [vec2(0.0, 0.0), vec2(1000.0, 700.0), vec2(123.4, 567.8)] {
                assert!(close(t.screen_to_doc(t.doc_to_screen(p)), p), "{rot} {mirror} {zoom} {p:?}");
            }
            // The view centre is always drawn at the middle of the canvas.
            assert!((t.doc_to_screen(v.center) - canvas().center()).length() < 1e-3);
        }
        // Unrotated: +x in the document is +x on screen; mirrored: −x.
        v.rotation = 0.0;
        v.mirror = false;
        v.zoom = 2.0;
        let t = v.transform(canvas());
        assert_eq!(t.doc_to_screen(v.center + vec2(10.0, 5.0)) - canvas().center(), vec2(20.0, 10.0));
        v.mirror = true;
        let t = v.transform(canvas());
        assert_eq!(t.doc_to_screen(v.center + vec2(10.0, 5.0)) - canvas().center(), vec2(-20.0, 10.0));
    }

    #[test]
    fn zooming_and_rotating_keep_the_anchor_fixed() {
        let mut v = View::new(1, 1, vec2(1000.0, 700.0), 1);
        v.rotation = 0.4;
        v.mirror = true;
        let anchor = pos2(300.0, 420.0);
        let under = v.transform(canvas()).screen_to_doc(anchor);
        v.zoom_about(canvas(), anchor, 3.0);
        assert!(close(v.transform(canvas()).screen_to_doc(anchor), under));
        v.rotate_about(canvas(), anchor, 1.1);
        assert!(close(v.transform(canvas()).screen_to_doc(anchor), under));
        v.zoom_step(canvas(), anchor, false);
        assert!(close(v.transform(canvas()).screen_to_doc(anchor), under));
        // Zoom is clamped.
        v.zoom_about(canvas(), anchor, 1e9);
        assert_eq!(v.zoom, MAX_ZOOM);
        v.zoom_about(canvas(), anchor, 1e-12);
        assert_eq!(v.zoom, MIN_ZOOM);
    }

    #[test]
    fn zoom_steps_walk_the_ladder() {
        let mut v = View::new(1, 1, vec2(100.0, 100.0), 1);
        let c = canvas().center();
        v.zoom = 1.0;
        v.zoom_step(canvas(), c, true);
        assert_eq!(v.zoom, 1.5);
        v.zoom_step(canvas(), c, true);
        assert_eq!(v.zoom, 2.0);
        v.zoom = 0.9;
        v.zoom_step(canvas(), c, true);
        assert_eq!(v.zoom, 1.0);
        v.zoom_step(canvas(), c, false);
        assert!((v.zoom - 2.0 / 3.0).abs() < 1e-6);
    }

    #[test]
    fn panning_moves_content_with_the_pointer() {
        let mut v = View::new(1, 1, vec2(1000.0, 700.0), 1);
        v.zoom = 2.0;
        v.rotation = 0.9;
        v.mirror = true;
        let grabbed = pos2(400.0, 300.0);
        let under = v.transform(canvas()).screen_to_doc(grabbed);
        let drag = vec2(37.0, -12.0);
        v.pan(canvas(), drag);
        assert!(close(v.transform(canvas()).screen_to_doc(grabbed + drag), under));
    }

    #[test]
    fn fit_shows_everything_even_when_rotated() {
        let size = vec2(2000.0, 500.0);
        let mut v = View::new(1, 1, size, 1);
        for rot in [0.0, 0.5, std::f32::consts::FRAC_PI_2] {
            v.rotation = rot;
            v.fit_cap = f32::INFINITY;
            v.fit(canvas(), size);
            let t = v.transform(canvas());
            for p in [vec2(0.0, 0.0), vec2(size.x, 0.0), size, vec2(0.0, size.y)] {
                assert!(canvas().contains(t.doc_to_screen(p)), "{rot}");
            }
        }
        // Unrotated, the wide image is limited by width.
        v.rotation = 0.0;
        v.fit(canvas(), size);
        assert!((v.zoom - (800.0 - 32.0) / 2000.0).abs() < 1e-5);
        // New views do not enlarge small images past 1:1.
        let mut small = View::new(2, 1, vec2(64.0, 64.0), 1);
        small.fit(canvas(), vec2(64.0, 64.0));
        assert_eq!(small.zoom, 1.0);
    }

    #[test]
    fn visible_rect_covers_what_is_on_screen() {
        let bounds = IRect::from_size(4000, 3000);
        let mut v = View::new(1, 1, vec2(4000.0, 3000.0), 1);
        v.zoom = 1.0;
        let r = v.visible_doc_rect(canvas(), bounds);
        // 800×600 points at 1:1 around the centre, plus a pixel of slack.
        assert_eq!(r, IRect::new(1599, 1199, 2401, 1801));
        v.rotation = std::f32::consts::FRAC_PI_4;
        let r2 = v.visible_doc_rect(canvas(), bounds);
        assert!(r2.width() > r.width() && r2.height() > r.height());
        v.rotation = 0.0;
        v.zoom = 0.01;
        assert_eq!(v.visible_doc_rect(canvas(), bounds), bounds);
        v.center = vec2(-90000.0, 0.0);
        v.zoom = 1.0;
        assert!(v.visible_doc_rect(canvas(), bounds).is_empty());
    }

    #[test]
    fn angles_wrap_and_snap() {
        use std::f32::consts::PI;
        assert_eq!(wrap_angle(1e-6), 0.0);
        assert!((wrap_angle(3.0 * PI / 2.0) + PI / 2.0).abs() < 1e-5);
        assert!((wrap_angle(-3.0 * PI / 2.0) - PI / 2.0).abs() < 1e-5);
        let mut v = View::new(1, 1, vec2(10.0, 10.0), 1);
        v.rotation = 0.3;
        v.toggle_mirror();
        assert!(v.mirror && (v.rotation + 0.3).abs() < 1e-6);
    }
}
