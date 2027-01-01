//! The colour picker: a choice of two-dimensional selectors over a row of
//! sliders for each colour model.
//!
//! Everything edits a [`ColorState`], which keeps each model's own numbers,
//! so a hue chosen on a wheel is still there after a trip through black.

use crate::color::{self, ColorState, Model, OKLCH_CHROMA_MAX, Rgba};
use crate::colorspace::ColorSpace;
use eframe::egui::{self, Color32, Pos2, Rect, RichText, Sense, Stroke, Vec2, pos2, vec2};
use std::f32::consts::TAU;

/// The area above the sliders in which a colour is picked by position.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Selector {
    HsvSquare,
    HslSquare,
    LchSquare,
    Triangle,
    HsvWheel,
    LchWheel,
    Hidden,
}

impl Selector {
    pub const ALL: [Selector; 7] = [
        Selector::HsvSquare,
        Selector::HslSquare,
        Selector::LchSquare,
        Selector::Triangle,
        Selector::HsvWheel,
        Selector::LchWheel,
        Selector::Hidden,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Selector::HsvSquare => "HSV square",
            Selector::HslSquare => "HSL square",
            Selector::LchSquare => "OKLCH square",
            Selector::Triangle => "HSV triangle",
            Selector::HsvWheel => "HSV wheel",
            Selector::LchWheel => "OKLCH wheel",
            Selector::Hidden => "Sliders only",
        }
    }

    fn hint(self) -> &'static str {
        match self {
            Selector::HsvSquare => "Saturation across, value up, over a strip of hues",
            Selector::HslSquare => "Saturation across, lightness up (white at the top), over a strip of hues",
            Selector::LchSquare => "Chroma across, lightness up, for one hue. Only the colours the screen can show are drawn",
            Selector::Triangle => "A ring of hues round a triangle running from the pure hue to white and black",
            Selector::HsvWheel => "Hue round the wheel, saturation outwards, over a strip for value",
            Selector::LchWheel => "Hue round the wheel, chroma outwards, at one lightness: every colour on it looks equally light",
            Selector::Hidden => "No picking area, just the sliders",
        }
    }
}

/// What the texture behind the OKLCH selectors currently shows.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
    /// Chroma × lightness at this hue, in steps of [`Field::HUE_STEPS`].
    Square(u16),
    /// Hue × chroma at this lightness, in steps of [`Field::LIGHT_STEPS`].
    Wheel(u16),
}

impl Field {
    const HUE_STEPS: f32 = 720.0;
    const LIGHT_STEPS: f32 = 500.0;
}

/// Which part of the triangle selector a drag began on, and so belongs to
/// until the button is let go.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    Ring,
    Triangle,
}

pub struct Picker {
    pub selector: Selector,
    /// The model the sliders show.
    pub model: Model,
    field: Option<(Field, Look, egui::TextureHandle)>,
    grabbed: Option<Part>,
}

impl Default for Picker {
    fn default() -> Self {
        Self { selector: Selector::HsvSquare, model: Model::Hsv, field: None, grabbed: None }
    }
}

fn c32(rgb: [f32; 3]) -> Color32 {
    let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
    Color32::from_rgb(q(rgb[0]), q(rgb[1]), q(rgb[2]))
}

/// How the colours a picker works with get onto the screen.
#[derive(Clone, PartialEq)]
pub struct Look {
    /// The space the picker's numbers are in: the image's.
    pub space: ColorSpace,
    /// The space the screen shows.
    pub screen: ColorSpace,
}

impl Look {
    /// The numbers go to the screen as they are.
    fn plain(&self) -> bool {
        self.space == self.screen
    }

    /// One of the picker's colours as the screen is to be sent it.
    pub fn c32(&self, rgb: [f32; 3]) -> Color32 {
        if self.plain() {
            return c32(rgb);
        }
        let c = self.screen.color_from_srgb(self.space.color_to_srgb(Rgba::rgb(rgb[0], rgb[1], rgb[2])));
        c32([c.r, c.g, c.b])
    }
}

/// The ring that marks the current colour: light on dark, so it shows on
/// anything.
fn marker(painter: &egui::Painter, at: Pos2) {
    painter.circle_stroke(at, 5.0, Stroke::new(2.5, Color32::from_black_alpha(160)));
    painter.circle_stroke(at, 5.0, Stroke::new(1.2, Color32::WHITE));
}

/// The direction of a hue on the wheels: red to the right, turning
/// anticlockwise, as the OKLab plane is usually drawn.
fn spoke(hue: f32) -> Vec2 {
    let (sin, cos) = (hue * TAU).sin_cos();
    vec2(cos, -sin)
}

fn hue_of(d: Vec2) -> f32 {
    ((-d.y).atan2(d.x) / TAU).rem_euclid(1.0)
}

/// A strip of colours with a handle at `t` (`0.0..=1.0`). Returns the new
/// position while the pointer is moving the handle.
fn bar(ui: &mut egui::Ui, look: &Look, size: Vec2, t: f32, stops: u32, color_at: impl Fn(f32) -> [f32; 3]) -> Option<f32> {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
    let new = resp.interact_pointer_pos().map(|p| ((p.x - rect.left()) / rect.width()).clamp(0.0, 1.0)).filter(|n| *n != t);
    if !ui.is_rect_visible(rect) {
        return new;
    }
    let mut mesh = egui::Mesh::default();
    for i in 0..=stops {
        let f = i as f32 / stops as f32;
        let x = rect.left() + f * rect.width();
        let c = look.c32(color_at(f));
        mesh.colored_vertex(pos2(x, rect.top()), c);
        mesh.colored_vertex(pos2(x, rect.bottom()), c);
        if i < stops {
            let k = i * 2;
            mesh.add_triangle(k, k + 2, k + 1);
            mesh.add_triangle(k + 2, k + 3, k + 1);
        }
    }
    let painter = ui.painter_at(rect.expand(2.0));
    painter.add(egui::Shape::mesh(mesh));
    let x = rect.left() + new.unwrap_or(t).clamp(0.0, 1.0) * rect.width();
    let knob = Rect::from_center_size(pos2(x, rect.center().y), vec2(6.0, rect.height() + 2.0));
    painter.rect_stroke(knob, 2.0, Stroke::new(2.5, Color32::from_black_alpha(160)), egui::StrokeKind::Middle);
    painter.rect_stroke(knob, 2.0, Stroke::new(1.2, Color32::WHITE), egui::StrokeKind::Middle);
    new
}

/// A strip running the whole width of the panel.
fn wide_bar(ui: &mut egui::Ui, look: &Look, t: f32, stops: u32, color_at: impl Fn(f32) -> [f32; 3]) -> Option<f32> {
    ui.add_space(4.0);
    let size = vec2(ui.available_width(), 16.0);
    bar(ui, look, size, t, stops, color_at)
}

/// Where in a rectangle the pointer is, as fractions: across, and up from
/// the bottom.
fn across_and_up(rect: Rect, p: Pos2) -> (f32, f32) {
    (((p.x - rect.left()) / rect.width()).clamp(0.0, 1.0), 1.0 - ((p.y - rect.top()) / rect.height()).clamp(0.0, 1.0))
}

fn square_size(ui: &egui::Ui) -> Vec2 {
    let width = ui.available_width();
    vec2(width, (width * 0.7).round())
}

/// A square allocation for the round selectors, centred in the panel.
fn round_area(ui: &mut egui::Ui) -> (Rect, egui::Response) {
    let side = ui.available_width().min(172.0);
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), side), Sense::click_and_drag());
    (Rect::from_center_size(rect.center(), Vec2::splat(side)), resp)
}

/// Weights of `p` on the corners of a triangle; they sum to 1 and are all
/// positive inside it.
fn barycentric(p: Pos2, [a, b, c]: [Pos2; 3]) -> [f32; 3] {
    let (v0, v1, v2) = (b - a, c - a, p - a);
    let den = v0.x * v1.y - v1.x * v0.y;
    let wb = (v2.x * v1.y - v1.x * v2.y) / den;
    let wc = (v0.x * v2.y - v2.x * v0.y) / den;
    [1.0 - wb - wc, wb, wc]
}

/// The point of a triangle nearest to `p`.
fn nearest_in_triangle(p: Pos2, tri: [Pos2; 3]) -> Pos2 {
    if barycentric(p, tri).iter().all(|w| *w >= 0.0) {
        return p;
    }
    let mut best = tri[0];
    for i in 0..3 {
        let (a, b) = (tri[i], tri[(i + 1) % 3]);
        let ab = b - a;
        let t = ((p - a).dot(ab) / ab.length_sq()).clamp(0.0, 1.0);
        let q = a + ab * t;
        if q.distance_sq(p) < best.distance_sq(p) {
            best = q;
        }
    }
    best
}

/// The chroma × lightness plane of one hue. Colours the screen cannot show
/// are left clear, so the shape of what is available shows.
fn lch_square_image(look: &Look, hue: f32) -> egui::ColorImage {
    const W: usize = 128;
    const H: usize = 90;
    let step = OKLCH_CHROMA_MAX / W as f32;
    let mut pixels = Vec::with_capacity(W * H);
    for j in 0..H {
        let lightness = 1.0 - (j as f32 + 0.5) / H as f32;
        let max = color::oklch_max_chroma(lightness, hue);
        for i in 0..W {
            let chroma = (i as f32 + 0.5) * step;
            // How much of this pixel lies inside the boundary.
            let cover = ((max - chroma) / step + 0.5).clamp(0.0, 1.0);
            pixels.push(if cover > 0.0 {
                look.c32(color::oklch_to_rgb([lightness, chroma.min(max), hue])).gamma_multiply(cover)
            } else {
                Color32::TRANSPARENT
            });
        }
    }
    egui::ColorImage::new([W, H], pixels)
}

/// The hue × chroma disc at one lightness, clear where the screen has no
/// such colour.
fn lch_wheel_image(look: &Look, lightness: f32) -> egui::ColorImage {
    const N: usize = 176;
    const SPOKES: usize = 360;
    let limits: Vec<f32> = (0..SPOKES).map(|i| color::oklch_max_chroma(lightness, i as f32 / SPOKES as f32)).collect();
    let step = OKLCH_CHROMA_MAX * 2.0 / N as f32;
    let mut pixels = Vec::with_capacity(N * N);
    for j in 0..N {
        let y = 1.0 - (j as f32 + 0.5) / N as f32 * 2.0;
        for i in 0..N {
            let x = (i as f32 + 0.5) / N as f32 * 2.0 - 1.0;
            let chroma = x.hypot(y) * OKLCH_CHROMA_MAX;
            let hue = (y.atan2(x) / TAU).rem_euclid(1.0);
            let at = hue * SPOKES as f32;
            let (k, f) = (at as usize % SPOKES, at.fract());
            let max = limits[k] + (limits[(k + 1) % SPOKES] - limits[k]) * f;
            let cover = ((max - chroma) / step + 0.5).clamp(0.0, 1.0);
            pixels.push(if cover > 0.0 {
                look.c32(color::oklch_to_rgb([lightness, chroma.min(max), hue])).gamma_multiply(cover)
            } else {
                Color32::TRANSPARENT
            });
        }
    }
    egui::ColorImage::new([N, N], pixels)
}

impl Picker {
    /// Show the selector and the sliders. Returns true if the colour changed.
    pub fn show(&mut self, ui: &mut egui::Ui, state: &mut ColorState, look: &Look) -> bool {
        egui::ComboBox::from_id_salt("specks-colour-selector").width(ui.available_width()).selected_text(self.selector.name()).show_ui(
            ui,
            |ui| {
                for s in Selector::ALL {
                    ui.selectable_value(&mut self.selector, s, s.name()).on_hover_text(s.hint());
                }
            },
        );
        ui.add_space(4.0);
        let mut changed = match self.selector {
            Selector::HsvSquare => square(ui, look, state, Model::Hsv),
            Selector::HslSquare => square(ui, look, state, Model::Hsl),
            Selector::LchSquare => self.lch_square(ui, state, look),
            Selector::Triangle => self.triangle(ui, state, look),
            Selector::HsvWheel => hsv_wheel(ui, look, state),
            Selector::LchWheel => self.lch_wheel(ui, state, look),
            Selector::Hidden => false,
        };
        if self.selector != Selector::Hidden {
            ui.add_space(6.0);
        }
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 1.0;
            ui.spacing_mut().button_padding.x = 5.0;
            for m in Model::ALL {
                if ui.selectable_label(self.model == m, RichText::new(m.name()).small()).on_hover_text(m.description()).clicked() {
                    self.model = m;
                }
            }
        });
        changed |= self.sliders(ui, state, look);
        changed
    }

    /// One row per number of the model: its letter, a strip showing what
    /// each position would give, and the number itself.
    fn sliders(&mut self, ui: &mut egui::Ui, state: &mut ColorState, look: &Look) -> bool {
        const NUMBER: f32 = 46.0;
        const LETTER: f32 = 11.0;
        let model = self.model;
        let before = state.get(model);
        let mut v = before;
        for (i, ch) in model.channels().iter().enumerate() {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.add_sized([LETTER, 16.0], egui::Label::new(ch.label).selectable(false)).on_hover_text(ch.name);
                let width = (ui.available_width() - NUMBER - 4.0).max(24.0);
                // Hues and OKLCH's clipped colours bend; the rest run straight
                // or have one corner half-way.
                let stops = if ch.hue || model == Model::Oklch { 36 } else { 12 };
                let at = |t: f32| {
                    let mut w = before;
                    w[i] = t * ch.max;
                    model.to_rgb(w)
                };
                if let Some(t) = bar(ui, look, vec2(width, 16.0), v[i] / ch.max, stops, at) {
                    v[i] = t * ch.max;
                }
                let top = (ch.max * ch.scale) as f64;
                let mut shown = (v[i] * ch.scale) as f64;
                let number =
                    egui::DragValue::new(&mut shown).range(0.0..=top).speed(top / 250.0).fixed_decimals(ch.decimals).suffix(ch.suffix);
                if ui.add_sized([NUMBER, 18.0], number).on_hover_text(ch.name).changed() {
                    v[i] = shown as f32 / ch.scale;
                }
            });
        }
        if v == before {
            return false;
        }
        state.set(model, v);
        true
    }

    fn field(&mut self, ctx: &egui::Context, want: Field, look: &Look) -> egui::TextureId {
        if let Some((have, shown, texture)) = &self.field
            && *have == want
            && shown == look
        {
            return texture.id();
        }
        let image = match want {
            Field::Square(hue) => lch_square_image(look, hue as f32 / Field::HUE_STEPS),
            Field::Wheel(lightness) => lch_wheel_image(look, lightness as f32 / Field::LIGHT_STEPS),
        };
        let options = egui::TextureOptions::LINEAR;
        match &mut self.field {
            Some((have, shown, texture)) => {
                texture.set(image, options);
                *have = want;
                *shown = look.clone();
                texture.id()
            }
            None => {
                let texture = ctx.load_texture("specks-colour-field", image, options);
                let id = texture.id();
                self.field = Some((want, look.clone(), texture));
                id
            }
        }
    }

    fn lch_square(&mut self, ui: &mut egui::Ui, state: &mut ColorState, look: &Look) -> bool {
        let mut lch = state.get(Model::Oklch);
        let before = lch;
        let (rect, resp) = ui.allocate_exact_size(square_size(ui), Sense::click_and_drag());
        if let Some(p) = resp.interact_pointer_pos() {
            let (x, y) = across_and_up(rect, p);
            lch[0] = y;
            lch[1] = (x * OKLCH_CHROMA_MAX).min(color::oklch_max_chroma(y, lch[2]));
        }
        let texture = self.field(ui.ctx(), Field::Square((lch[2] * Field::HUE_STEPS).round() as u16), look);
        let painter = ui.painter_at(rect.expand(1.0));
        painter.rect_filled(rect, 0.0, ui.visuals().extreme_bg_color);
        painter.image(texture, rect, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
        marker(&painter, pos2(rect.left() + lch[1] / OKLCH_CHROMA_MAX * rect.width(), rect.bottom() - lch[0] * rect.height()));

        // An even lightness and chroma, so the strip shows hue and nothing else.
        if let Some(h) = wide_bar(ui, look, lch[2], 48, |t| color::oklch_to_rgb([0.75, 0.12, t])) {
            lch[2] = h;
        }
        if lch == before {
            return false;
        }
        state.set(Model::Oklch, lch);
        true
    }

    fn lch_wheel(&mut self, ui: &mut egui::Ui, state: &mut ColorState, look: &Look) -> bool {
        let mut lch = state.get(Model::Oklch);
        let before = lch;
        let (rect, resp) = round_area(ui);
        let (center, radius) = (rect.center(), rect.width() / 2.0 - 2.0);
        if let Some(p) = resp.interact_pointer_pos() {
            let d = p - center;
            if d.length() > 0.5 {
                lch[2] = hue_of(d);
            }
            lch[1] = ((d.length() / radius).min(1.0) * OKLCH_CHROMA_MAX).min(color::oklch_max_chroma(lch[0], lch[2]));
        }
        let texture = self.field(ui.ctx(), Field::Wheel((lch[0] * Field::LIGHT_STEPS).round() as u16), look);
        let painter = ui.painter_at(rect.expand(1.0));
        painter.circle_filled(center, radius, ui.visuals().extreme_bg_color);
        let disc = Rect::from_center_size(center, Vec2::splat(radius * 2.0));
        painter.image(texture, disc, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
        painter.circle_stroke(center, radius, Stroke::new(1.0, ui.visuals().widgets.noninteractive.bg_stroke.color));
        marker(&painter, center + spoke(lch[2]) * (lch[1] / OKLCH_CHROMA_MAX * radius));

        if let Some(l) = wide_bar(ui, look, lch[0], 36, |t| color::oklch_to_rgb([t, before[1], before[2]])) {
            lch[0] = l;
        }
        if lch == before {
            return false;
        }
        state.set(Model::Oklch, lch);
        true
    }

    /// A ring of hues round a triangle whose corners are the pure hue (to
    /// the right), white (upper left) and black (lower left).
    pub(super) fn triangle(&mut self, ui: &mut egui::Ui, state: &mut ColorState, look: &Look) -> bool {
        const RING: f32 = 15.0;
        let mut hsv = state.get(Model::Hsv);
        let before = hsv;
        let (rect, resp) = round_area(ui);
        let center = rect.center();
        let outer = rect.width() / 2.0 - 1.0;
        let inner = outer - RING;
        let corner = |turn: f32| center + spoke(turn) * (inner - 3.0);
        let tri = [corner(0.0), corner(1.0 / 3.0), corner(2.0 / 3.0)];

        match resp.interact_pointer_pos() {
            Some(p) => {
                let d = p - center;
                let part = *self.grabbed.get_or_insert(if d.length() > inner { Part::Ring } else { Part::Triangle });
                match part {
                    Part::Ring if d.length() > 0.5 => hsv[0] = hue_of(d),
                    Part::Ring => {}
                    Part::Triangle => {
                        // Weights of the pure hue, white and black.
                        let [hue, _, black] = barycentric(nearest_in_triangle(p, tri), tri);
                        let value = (1.0 - black).clamp(0.0, 1.0);
                        hsv[2] = value;
                        // Black has no saturation to read: keep the old one.
                        if value > 1e-4 {
                            hsv[1] = (hue / value).clamp(0.0, 1.0);
                        }
                    }
                }
            }
            None => self.grabbed = None,
        }

        let painter = ui.painter_at(rect.expand(1.0));
        let backdrop = ui.visuals().panel_fill;
        const N: u32 = 72;
        let mut mesh = egui::Mesh::default();
        for k in 0..=N {
            let turn = k as f32 / N as f32;
            let c = look.c32(color::hsv_to_rgb([turn, 1.0, 1.0]));
            mesh.colored_vertex(center + spoke(turn) * outer, c);
            mesh.colored_vertex(center + spoke(turn) * inner, c);
            if k < N {
                let i = k * 2;
                mesh.add_triangle(i, i + 2, i + 1);
                mesh.add_triangle(i + 2, i + 3, i + 1);
            }
        }
        let base = mesh.vertices.len() as u32;
        mesh.colored_vertex(tri[0], look.c32(color::hsv_to_rgb([hsv[0], 1.0, 1.0])));
        mesh.colored_vertex(tri[1], Color32::WHITE);
        mesh.colored_vertex(tri[2], Color32::BLACK);
        mesh.add_triangle(base, base + 1, base + 2);
        painter.add(egui::Shape::mesh(mesh));
        // Meshes have hard edges; a thin line in the panel's colour smooths them.
        painter.circle_stroke(center, outer, Stroke::new(1.5, backdrop));
        painter.circle_stroke(center, inner, Stroke::new(1.5, backdrop));
        painter.add(egui::Shape::closed_line(tri.to_vec(), Stroke::new(1.5, backdrop)));

        marker(&painter, center + spoke(hsv[0]) * (outer - RING / 2.0));
        let (s, v) = (hsv[1], hsv[2]);
        let at = tri[0].to_vec2() * (s * v) + tri[1].to_vec2() * (v * (1.0 - s)) + tri[2].to_vec2() * (1.0 - v);
        marker(&painter, at.to_pos2());

        if hsv == before {
            return false;
        }
        state.set(Model::Hsv, hsv);
        true
    }
}

/// Saturation across and value or lightness up, over a strip of hues.
fn square(ui: &mut egui::Ui, look: &Look, state: &mut ColorState, model: Model) -> bool {
    let mut v = state.get(model);
    let before = v;
    let (rect, resp) = ui.allocate_exact_size(square_size(ui), Sense::click_and_drag());
    if let Some(p) = resp.interact_pointer_pos() {
        (v[1], v[2]) = across_and_up(rect, p);
    }
    // Twelve steps put a row on HSL's corner at half lightness; between
    // rows both models run straight, so the mesh is exact. On the way to
    // another space's screen the runs bend a little: more steps follow them.
    let n: u32 = if look.plain() { 12 } else { 24 };
    let mut mesh = egui::Mesh::default();
    for y in 0..=n {
        for x in 0..=n {
            let (across, up) = (x as f32 / n as f32, 1.0 - y as f32 / n as f32);
            let at = pos2(rect.left() + across * rect.width(), rect.bottom() - up * rect.height());
            mesh.colored_vertex(at, look.c32(model.to_rgb([v[0], across, up, 0.0])));
            if x < n && y < n {
                let i = y * (n + 1) + x;
                mesh.add_triangle(i, i + 1, i + n + 1);
                mesh.add_triangle(i + 1, i + n + 2, i + n + 1);
            }
        }
    }
    let painter = ui.painter_at(rect.expand(1.0));
    painter.add(egui::Shape::mesh(mesh));
    marker(&painter, pos2(rect.left() + v[1] * rect.width(), rect.bottom() - v[2] * rect.height()));

    if let Some(h) = wide_bar(ui, look, v[0], 36, |t| color::hsv_to_rgb([t, 1.0, 1.0])) {
        v[0] = h;
    }
    if v == before {
        return false;
    }
    state.set(model, v);
    true
}

/// Hue round a disc and saturation outwards, at the current value, over a
/// strip for the value.
fn hsv_wheel(ui: &mut egui::Ui, look: &Look, state: &mut ColorState) -> bool {
    let mut hsv = state.get(Model::Hsv);
    let before = hsv;
    let (rect, resp) = round_area(ui);
    let (center, radius) = (rect.center(), rect.width() / 2.0 - 2.0);
    if let Some(p) = resp.interact_pointer_pos() {
        let d = p - center;
        if d.length() > 0.5 {
            hsv[0] = hue_of(d);
        }
        hsv[1] = (d.length() / radius).min(1.0);
    }
    // From the grey in the middle to the full colour at the rim is a
    // straight run in RGB, so a fan of triangles draws it exactly.
    const N: u32 = 72;
    let value = hsv[2];
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(center, look.c32([value; 3]));
    for k in 0..=N {
        let turn = k as f32 / N as f32;
        mesh.colored_vertex(center + spoke(turn) * radius, look.c32(color::hsv_to_rgb([turn, 1.0, value])));
        if k < N {
            mesh.add_triangle(0, k + 1, k + 2);
        }
    }
    let painter = ui.painter_at(rect.expand(1.0));
    painter.add(egui::Shape::mesh(mesh));
    painter.circle_stroke(center, radius, Stroke::new(1.5, ui.visuals().panel_fill));
    marker(&painter, center + spoke(hsv[0]) * (hsv[1] * radius));

    if let Some(v) = wide_bar(ui, look, hsv[2], 2, |t| color::hsv_to_rgb([before[0], before[1], t])) {
        hsv[2] = v;
    }
    if hsv == before {
        return false;
    }
    state.set(Model::Hsv, hsv);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn triangle_weights_and_clamping() {
        let tri = [pos2(10.0, 0.0), pos2(0.0, -10.0), pos2(0.0, 10.0)];
        let w = barycentric(pos2(10.0, 0.0), tri);
        assert!((w[0] - 1.0).abs() < 1e-5 && w[1].abs() < 1e-5 && w[2].abs() < 1e-5);
        let w = barycentric(pos2(0.0, 0.0), tri);
        assert!(w[0].abs() < 1e-5 && (w[1] - 0.5).abs() < 1e-5 && (w[2] - 0.5).abs() < 1e-5);
        // Inside stays put; outside lands on the nearest edge or corner.
        assert_eq!(nearest_in_triangle(pos2(3.0, 1.0), tri), pos2(3.0, 1.0));
        assert_eq!(nearest_in_triangle(pos2(-5.0, 2.0), tri), pos2(0.0, 2.0));
        assert_eq!(nearest_in_triangle(pos2(30.0, 0.0), tri), pos2(10.0, 0.0));
        assert_eq!(nearest_in_triangle(pos2(-3.0, 40.0), tri), pos2(0.0, 10.0));
    }

    #[test]
    fn hues_sit_where_the_wheel_draws_them() {
        for turn in [0.0, 0.125, 0.25, 0.5, 0.7, 0.99] {
            assert!((hue_of(spoke(turn) * 30.0) - turn).abs() < 1e-5);
        }
        // Red to the right, and a quarter turn on is straight up.
        assert!(spoke(0.0).x > 0.99 && spoke(0.25).y < -0.99);
    }

    #[test]
    fn pickers_show_the_images_colours_as_the_screen_has_them() {
        use crate::colorspace::Standard;
        let (srgb, p3) = (ColorSpace::srgb(), ColorSpace::standard(Standard::DisplayP3));
        let look = |space: &ColorSpace, screen: &ColorSpace| Look { space: space.clone(), screen: screen.clone() };
        let red = [1.0, 0.0, 0.0];
        // Where image and screen agree the numbers go straight through.
        assert!(look(&srgb, &srgb).plain() && look(&p3, &p3).plain() && !look(&p3, &srgb).plain());
        assert_eq!(look(&srgb, &srgb).c32(red), Color32::from_rgb(255, 0, 0));
        assert_eq!(look(&p3, &p3).c32(red), Color32::from_rgb(255, 0, 0));
        // sRGB's red on a wider screen is less than that screen's reddest.
        assert_eq!(look(&srgb, &p3).c32(red), Color32::from_rgb(234, 51, 35));
        // A wide image's reddest red is more than an sRGB screen has: it
        // shows as the nearest, the same as a red that is only sRGB's.
        assert_eq!(look(&p3, &srgb).c32(red), Color32::from_rgb(255, 0, 0));
        assert_eq!(look(&p3, &srgb).c32([0.9175, 0.2003, 0.1386]), Color32::from_rgb(255, 0, 0));
        // Greys are greys everywhere.
        assert_eq!(look(&p3, &srgb).c32([0.5; 3]), Color32::from_rgb(128, 128, 128));
    }

    #[test]
    fn the_oklch_fields_show_only_colours_the_screen_has() {
        let plain = Look { space: ColorSpace::srgb(), screen: ColorSpace::srgb() };
        let square = lch_square_image(&plain, 0.4);
        let [w, h] = square.resolution();
        let at = |x: usize, y: usize| square.pixels()[y * w + x];
        // No chroma is always there; full chroma near white never is.
        assert!((0..h).all(|y| at(0, y).a() == 255));
        assert_eq!(at(w - 1, 1).a(), 0);
        assert!(at(w / 3, h / 4).a() == 255, "a light green exists");

        let wheel = lch_wheel_image(&plain, 0.7);
        let [n, _] = wheel.resolution();
        let at = |x: usize, y: usize| wheel.pixels()[y * n + x];
        let mid = at(n / 2, n / 2);
        assert!(mid.a() == 255 && mid.r().abs_diff(mid.g()) <= 2 && mid.g().abs_diff(mid.b()) <= 2, "grey in the middle: {mid:?}");
        assert_eq!(at(1, 1).a(), 0, "nothing in the corners");
        assert_eq!(at(n - 2, n / 2).a(), 0, "nor at the rim, where no colour reaches");
    }
}
