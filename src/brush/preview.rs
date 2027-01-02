//! Renders sample strokes: preset thumbnails for the UI and a contact sheet
//! of every preset for checking the engines by eye.

use super::stroke::{Stroke, paint_path};
use super::{Brush, EngineKind, RawSample, StrokeParams};
use crate::color::Rgba;
use crate::composite::flatten_rgba8;
use crate::document::Document;
use crate::tiles::IRect;
use eframe::egui::vec2;

/// An S-shaped stroke across a `w`×`h` area that presses in and lifts off.
pub fn sample_stroke(w: f32, h: f32) -> Vec<RawSample> {
    let n = 96;
    (0..n)
        .map(|i| {
            let t = i as f32 / (n - 1) as f32;
            let x = w * (0.08 + 0.84 * t);
            let y = h * (0.5 - 0.27 * (t * std::f32::consts::TAU).sin());
            // Ease in to full pressure by mid-stroke, then lift.
            let pressure = (t * std::f32::consts::PI).sin().powf(0.8).max(0.02);
            let mut s = RawSample::new(x, y, pressure, t as f64 * 0.9);
            s.tilt = vec2(0.35, -0.2);
            s
        })
        .collect()
}

/// Paint a preview of `brush` into a fresh document of the given size.
///
/// `scale_to_fit` shrinks oversized brushes so the stroke stays readable in
/// a small thumbnail.
pub fn render_preview(brush: &Brush, w: i32, h: i32, ink: Rgba, paper: Rgba, scale_to_fit: bool) -> Document {
    let mut doc = Document::new(0, "preview", w, h, Some(paper));
    let mut brush = brush.clone();
    if scale_to_fit {
        brush.size = brush.size.min(h as f32 * 0.42);
    }
    // Engines that work on existing paint need some to work on.
    let needs_paint =
        brush.is_direct() || brush.erase || matches!(brush.engine, EngineKind::Clone | EngineKind::Heal | EngineKind::Retouch);
    if needs_paint {
        let layer = &mut doc.active_layer_mut().pixels;
        let stripes = [Rgba::from_u8(214, 73, 51), Rgba::from_u8(245, 189, 65), Rgba::from_u8(52, 120, 198), Rgba::from_u8(46, 46, 52)];
        let band = (w / 9).max(4);
        for (i, c) in stripes.iter().enumerate() {
            let x0 = w / 9 + i as i32 * band * 2;
            layer.fill_rect(IRect::new(x0, h / 5, x0 + band, h - h / 5), c.to_px());
        }
    }
    let samples = sample_stroke(w as f32, h as f32);
    let clone_source = Some(vec2(w as f32 * 0.2, h as f32 * 0.5));
    if brush.engine == EngineKind::Water && brush.water.pigment <= 0.0 {
        // Clear water is seen only in paint that is still wet.
        let wash = super::Water { pigment: 1.0, water: 0.8, ..brush.water };
        let wash = Brush { size: h as f32 * 0.5, water: wash, ..brush.clone() };
        let color = Rgba::from_u8(52, 120, 198);
        let params = StrokeParams { brush: wash, color, zoom: 1.0, seed: 1, erase: false, clone_source: None, symmetry: Vec::new() };
        let across: Vec<RawSample> =
            (0..=30).map(|i| RawSample::new(w as f32 * (0.15 + 0.7 * i as f32 / 30.0), h as f32 * 0.5, 1.0, f64::from(i) * 0.01)).collect();
        let mut stroke = Stroke::begin(&mut doc, params, across[0]);
        stroke.add(&mut doc, &across[1..]);
        stroke.rest(&mut doc);
    }
    let params = StrokeParams { brush, color: ink, zoom: 1.0, seed: 0x5EED, erase: false, clone_source, symmetry: Vec::new() };
    paint_path(&mut doc, params, &samples);
    doc
}

/// A grid of every preset, as straight-alpha RGBA8. Returns pixels and size.
pub fn contact_sheet(brushes: &[Brush], cell_w: i32, cell_h: i32, columns: usize) -> (Vec<u8>, u32, u32) {
    let rows = brushes.len().div_ceil(columns.max(1));
    let (w, h) = (cell_w * columns as i32, cell_h * rows as i32);
    let mut out = vec![255u8; (w * h * 4) as usize];
    for (i, brush) in brushes.iter().enumerate() {
        let doc = render_preview(brush, cell_w - 2, cell_h - 2, Rgba::from_u8(24, 26, 32), Rgba::WHITE, false);
        let px = flatten_rgba8(doc.source());
        let (ox, oy) = ((i % columns) as i32 * cell_w + 1, (i / columns) as i32 * cell_h + 1);
        for y in 0..cell_h - 2 {
            let src = (y * (cell_w - 2) * 4) as usize;
            let dst = (((oy + y) * w + ox) * 4) as usize;
            let len = ((cell_w - 2) * 4) as usize;
            out[dst..dst + len].copy_from_slice(&px[src..src + len]);
        }
    }
    // Cell borders.
    for y in 0..h {
        for x in 0..w {
            if x % cell_w == 0 || y % cell_h == 0 {
                let i = ((y * w + x) * 4) as usize;
                out[i..i + 4].copy_from_slice(&[200, 200, 205, 255]);
            }
        }
    }
    (out, w as u32, h as u32)
}
