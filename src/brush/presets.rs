//! The built-in brush library.

use super::hairs::Hairs as Bundle;
use super::hand::Hand;
use super::nib::Nib as Quill;
use super::water::Water as Wash;
use super::{Aim, Brush, Crossing, Cut, EngineKind, Ferrule, Link, Mark, Medium, Paints, Push, Rotation, Sheet, SketchMode, Tip, Touch};
use crate::blend::BlendMode;

pub struct Preset {
    pub category: &'static str,
    pub brush: Brush,
}

fn base(name: &str, engine: EngineKind) -> Brush {
    Brush { name: name.to_owned(), engine, ..Brush::default() }
}

pub fn catalog() -> Vec<Preset> {
    let mut out = Vec::new();
    let mut add = |category: &'static str, brush: Brush| out.push(Preset { category, brush });
    use EngineKind::*;

    // ---- Drawing ----
    add(
        "Draw",
        Brush {
            size: 5.0,
            hardness: 0.5,
            flow: 0.55,
            spacing: 0.12,
            size_pressure: 0.35,
            flow_pressure: 0.9,
            grain: 0.85,
            smoothing: 0.1,
            ..base("Pencil", Stamp)
        },
    );
    add(
        "Draw",
        Brush {
            size: 14.0,
            hardness: 0.3,
            flow: 0.4,
            spacing: 0.1,
            size_pressure: 0.3,
            flow_pressure: 0.95,
            grain: 1.0,
            grain_scale: 1.5,
            tilt_stretch: 0.6,
            rotation: Rotation::Tilt,
            smoothing: 0.1,
            ..base("Soft graphite", Stamp)
        },
    );
    add("Draw", Brush { size: 7.0, size_pressure: 0.9, smoothing: 0.35, ..base("Ink pen", Ink) });
    add("Draw", Brush { size: 3.0, size_pressure: 0.25, smoothing: 0.3, ..base("Fine liner", Ink) });
    let hand = Hand { after: 0.35, taper: [18.0, 40.0], ..Hand::default() };
    add("Draw", Brush { size: 9.0, size_pressure: 0.6, smoothing: 0.3, hand, ..base("Comic pen", Ink) });
    add("Draw", Brush { size: 22.0, size_pressure: 1.0, size_speed: 0.35, smoothing: 0.4, ..base("Brush pen", Ink) });
    add("Draw", Brush { size: 26.0, angle: -40.0, roundness: 0.1, size_pressure: 0.3, smoothing: 0.3, ..base("Calligraphy", Calligraphy) });
    add(
        "Draw",
        Brush {
            size: 28.0,
            opacity: 0.55,
            hardness: 0.9,
            roundness: 0.45,
            angle: 60.0,
            spacing: 0.06,
            blend: BlendMode::Multiply,
            smoothing: 0.2,
            ..base("Marker", Stamp)
        },
    );
    add("Draw", Brush { size: 20.0, smoothing: 0.3, ..base("Fill outline", Fill) });
    add("Draw", Brush { size: 1.0, smoothing: 0.0, ..base("Pixel", Pixel) });

    // ---- Painting ----
    add("Paint", Brush { size: 24.0, hardness: 0.95, spacing: 0.08, size_pressure: 0.6, ..base("Hard round", Stamp) });
    add("Paint", Brush { size: 60.0, hardness: 0.0, flow: 0.5, spacing: 0.08, flow_pressure: 0.85, ..base("Soft round", Stamp) });
    add(
        "Paint",
        Brush {
            size: 90.0,
            flow: 0.12,
            rate: 30.0,
            flow_pressure: 0.8,
            tilt_stretch: 0.7,
            rotation: Rotation::Tilt,
            ..base("Airbrush", Airbrush)
        },
    );
    add(
        "Paint",
        Brush {
            size: 44.0,
            bristles: 70,
            fibre_width: 1.6,
            roundness: 0.3,
            angle: 90.0,
            rotation: Rotation::Direction,
            flow: 0.8,
            size_pressure: 0.35,
            jitter_val: 0.08,
            smoothing: 0.25,
            ..base("Flat bristle", Bristle)
        },
    );
    add(
        "Paint",
        Brush {
            size: 34.0,
            bristles: 140,
            fibre_width: 2.2,
            flow: 0.9,
            size_pressure: 0.5,
            jitter_val: 0.1,
            jitter_hue: 0.02,
            smoothing: 0.25,
            ..base("Round bristle", Bristle)
        },
    );
    add(
        "Paint",
        Brush {
            size: 50.0,
            bristles: 28,
            fibre_width: 1.1,
            flow: 0.6,
            size_pressure: 0.3,
            jitter_val: 0.12,
            smoothing: 0.2,
            ..base("Dry brush", Bristle)
        },
    );
    add(
        "Paint",
        Brush {
            size: 40.0,
            hardness: 0.7,
            flow: 0.7,
            spacing: 0.08,
            flow_pressure: 0.6,
            size_pressure: 0.3,
            wetness: 0.55,
            pickup: 0.35,
            smoothing: 0.2,
            ..base("Wet oil", Mixer)
        },
    );
    add(
        "Paint",
        Brush {
            size: 40.0,
            hardness: 0.75,
            flow: 0.8,
            spacing: 0.08,
            flow_pressure: 0.6,
            size_pressure: 0.3,
            wetness: 0.5,
            pickup: 0.3,
            pigment: true,
            smoothing: 0.2,
            ..base("Oil paint", Mixer)
        },
    );
    add(
        "Paint",
        Brush {
            size: 70.0,
            hardness: 0.35,
            opacity: 0.6,
            flow: 0.13,
            spacing: 0.12,
            flow_pressure: 0.6,
            tip: Tip::Sponge,
            jitter_angle: 1.0,
            jitter_flow: 0.4,
            scatter: 0.04,
            grain: 0.45,
            grain_scale: 2.0,
            ..base("Watercolour", Stamp)
        },
    );
    add(
        "Paint",
        Brush {
            size: 60.0,
            hardness: 0.55,
            flow: 0.35,
            opacity: 0.7,
            spacing: 0.06,
            size_pressure: 0.4,
            flow_pressure: 0.4,
            wet_edge: 1.0,
            blend: BlendMode::Multiply,
            ..base("Wet edges", Stamp)
        },
    );
    add(
        "Paint",
        Brush {
            size: 34.0,
            flow: 0.75,
            spacing: 0.14,
            flow_pressure: 0.75,
            size_pressure: 0.2,
            tip: Tip::Chalk,
            jitter_angle: 1.0,
            grain: 0.6,
            ..base("Chalk", Stamp)
        },
    );
    add(
        "Paint",
        Brush {
            size: 22.0,
            flow: 0.6,
            spacing: 0.1,
            roundness: 0.4,
            rotation: Rotation::Direction,
            angle: 90.0,
            flow_pressure: 0.85,
            tip: Tip::Chalk,
            jitter_angle: 0.04,
            scatter: 0.04,
            grain: 0.9,
            grain_scale: 1.3,
            ..base("Charcoal", Stamp)
        },
    );
    add(
        "Paint",
        Brush {
            size: 60.0,
            spacing: 0.03,
            flow: 0.16,
            flow_pressure: 0.7,
            tip: Tip::DryBristle,
            rotation: Rotation::Direction,
            angle: 90.0,
            ..base("Rake", Stamp)
        },
    );

    // ---- Texture and scatter ----
    add(
        "Texture",
        Brush {
            size: 70.0,
            flow: 0.5,
            spacing: 0.3,
            tip: Tip::Sponge,
            jitter_angle: 1.0,
            jitter_size: 0.3,
            scatter: 0.15,
            flow_pressure: 0.6,
            ..base("Sponge", Stamp)
        },
    );
    add(
        "Texture",
        Brush {
            size: 90.0,
            spacing: 0.7,
            tip: Tip::Splatter,
            jitter_angle: 1.0,
            jitter_size: 0.6,
            scatter: 0.5,
            ..base("Splatter", Stamp)
        },
    );
    add(
        "Texture",
        Brush {
            size: 40.0,
            spacing: 0.55,
            tip: Tip::Leaf,
            jitter_angle: 1.0,
            jitter_size: 0.5,
            scatter: 0.7,
            jitter_hue: 0.06,
            jitter_val: 0.2,
            jitter_sat: 0.15,
            ..base("Leaves", Stamp)
        },
    );
    add(
        "Texture",
        Brush {
            size: 30.0,
            spacing: 0.9,
            tip: Tip::Star,
            jitter_angle: 1.0,
            jitter_size: 0.75,
            scatter: 1.0,
            jitter_flow: 0.5,
            ..base("Sparkles", Stamp)
        },
    );
    add(
        "Texture",
        Brush {
            size: 90.0,
            flow: 0.7,
            hardness: 0.6,
            spacing: 0.08,
            density: 18.0,
            particle_size: 0.025,
            rate: 25.0,
            flow_pressure: 0.5,
            ..base("Spray paint", Spray)
        },
    );
    add(
        "Texture",
        Brush {
            size: 120.0,
            flow: 0.9,
            hardness: 0.9,
            spacing: 0.25,
            density: 2.5,
            particle_size: 0.07,
            rate: 6.0,
            jitter_val: 0.1,
            ..base("Speckle", Spray)
        },
    );

    // ---- Sketch ----
    let sketch = |name: &str, mode: SketchMode, size: f32, flow: f32, density: f32| Brush {
        size,
        flow,
        density,
        sketch: mode,
        fibre_width: 1.0,
        spacing: 0.08,
        flow_pressure: 0.5,
        smoothing: 0.1,
        ..base(name, Sketch)
    };
    add("Sketch", sketch("Sketchy", SketchMode::Sketchy, 45.0, 0.55, 45.0));
    add("Sketch", sketch("Shaded", SketchMode::Shaded, 60.0, 0.4, 100.0));
    add("Sketch", sketch("Web", SketchMode::Web, 90.0, 0.45, 60.0));
    add("Sketch", sketch("Fur", SketchMode::Fur, 50.0, 0.5, 60.0));
    add(
        "Sketch",
        Brush { size: 1.5, gap: 6.0, reach: 150.0, strength: 0.35, size_pressure: 0.3, flow_pressure: 0.5, ..base("Ribbon", Curve) },
    );
    add(
        "Sketch",
        Brush { size: 20.0, fibre_width: 1.0, bristles: 50, flow: 0.3, pull: 1.0, fan: 5.0, swing: 0.75, ..base("Threads", Thread) },
    );

    // ---- Patterns ----
    let link = |to: Aim| vec![Link { to, ..Link::default() }];
    add(
        "Pattern",
        Brush { size: 60.0, hardness: 1.0, angle: -45.0, gap: 8.0, fibre_width: 2.5, size_pressure: 0.8, ..base("Hatching", Hatch) },
    );
    add(
        "Pattern",
        Brush {
            size: 70.0,
            hardness: 0.4,
            angle: 45.0,
            gap: 9.0,
            fibre_width: 4.0,
            spacing: 0.15,
            crossing: Crossing::Square,
            links: link(Aim::Line),
            ..base("Cross-hatching", Hatch)
        },
    );
    add("Pattern", Brush { size: 10.0, hardness: 1.0, mark: Mark::Round, size_pressure: 1.0, ..base("Halftone", Grid) });
    add("Pattern", Brush { size: 16.0, mark: Mark::Square, from_image: true, ..base("Pixelate", Grid) });

    // ---- Effects ----
    add(
        "Effect",
        Brush { size: 36.0, hardness: 0.35, spacing: 0.05, strength: 0.78, flow_pressure: 0.5, smoothing: 0.1, ..base("Smudge", Smudge) },
    );
    add(
        "Effect",
        Brush {
            size: 50.0,
            hardness: 0.5,
            flow: 0.6,
            spacing: 0.08,
            flow_pressure: 0.6,
            wetness: 1.0,
            pickup: 0.5,
            ..base("Blender", Mixer)
        },
    );
    add("Effect", Brush { size: 60.0, hardness: 0.3, strength: 0.6, flow_pressure: 0.5, ..base("Blur", Blur) });
    add("Effect", Brush { size: 60.0, hardness: 0.3, strength: 0.5, flow_pressure: 0.5, ..base("Sharpen", Sharpen) });
    add("Effect", Brush { size: 44.0, hardness: 0.5, spacing: 0.08, ..base("Clone stamp", Clone) });
    add("Effect", Brush { size: 40.0, hardness: 0.7, spacing: 0.08, smoothing: 0.1, ..base("Spot heal", Heal) });
    add("Effect", Brush { size: 44.0, hardness: 0.7, spacing: 0.08, smoothing: 0.1, find: false, ..base("Heal from", Heal) });
    for (name, touch) in [("Dodge", Touch::Lighten), ("Burn", Touch::Darken), ("Fade colour", Touch::Dull)] {
        add(
            "Effect",
            Brush {
                size: 80.0,
                hardness: 0.0,
                flow: 0.35,
                opacity: if touch == Touch::Dull { 0.8 } else { 0.5 },
                spacing: 0.08,
                flow_pressure: 0.7,
                touch,
                ..base(name, Retouch)
            },
        );
    }
    add(
        "Effect",
        Brush { size: 40.0, hardness: 0.6, spacing: 0.05, flow_pressure: 0.5, paints: Paints::Normals, ..base("Normal map", Stamp) },
    );
    for (name, push, strength) in
        [("Push", Push::Along, 0.9), ("Grow", Push::Grow, 0.4), ("Shrink", Push::Shrink, 0.4), ("Twirl", Push::TwirlRight, 0.5)]
    {
        add(
            "Effect",
            Brush { size: 120.0, hardness: 0.0, spacing: 0.04, flow_pressure: 0.5, strength, push, smoothing: 0.1, ..base(name, Warp) },
        );
    }

    // ---- Worked out from how the real ones work ----
    let stick = |name: &str, medium, grade, force, size, grain| Brush {
        size,
        grain,
        smoothing: 0.1,
        stick: super::Stick { medium, grade, force, ..Default::default() },
        ..base(name, EngineKind::Stick)
    };
    add("Simulated", stick("Graphite HB", Medium::Graphite, 0.0, 2.5, 5.0, 0.5));
    add("Simulated", stick("Graphite 2H", Medium::Graphite, -2.0, 2.5, 4.0, 0.5));
    add("Simulated", stick("Graphite 6B", Medium::Graphite, 6.0, 3.0, 12.0, 0.5));
    add("Simulated", stick("Vine charcoal", Medium::Charcoal, 1.0, 2.0, 36.0, 0.6));
    add("Simulated", stick("Pressed charcoal", Medium::Pressed, 0.0, 4.0, 22.0, 0.5));
    add("Simulated", stick("Soft pastel", Medium::Pastel, 2.0, 3.0, 54.0, 0.7));
    add("Simulated", stick("Wax crayon", Medium::Crayon, 0.0, 5.0, 26.0, 0.6));

    let hairs = |name: &str, size, sheet, hairs: Bundle| Brush {
        size,
        sheet,
        grain: 0.5,
        smoothing: 0.15,
        hairs,
        // The flat ones are drawn across their width.
        rotation: if hairs.shape == Ferrule::Round { Rotation::Fixed } else { Rotation::Direction },
        angle: if hairs.shape == Ferrule::Round { 0.0 } else { 90.0 },
        ..base(name, EngineKind::Hairs)
    };
    let hog = Bundle { shape: Ferrule::Flat, count: 80, body: 0.8, load: 0.6, wet: 0.35, ..Bundle::default() };
    add("Simulated", hairs("Hog flat, oil", 44.0, Sheet::Canvas, hog));
    add("Simulated", hairs("Filbert, oil", 36.0, Sheet::Canvas, Bundle { shape: Ferrule::Filbert, count: 70, ..hog }));
    add("Simulated", hairs("Fan, oil", 60.0, Sheet::Canvas, Bundle { shape: Ferrule::Fan, count: 34, load: 0.4, ..hog }));
    let sable = Bundle { shape: Ferrule::Round, count: 90, length: 1.6, body: 0.35, load: 0.7, wet: 0.15, relief: 0.1, ..hog };
    add("Simulated", hairs("Sable round, gouache", 24.0, Sheet::Cartridge, sable));
    let ink = Bundle { body: 0.05, load: 0.45, wet: 0.0, relief: 0.0, length: 2.0, count: 120, ..sable };
    add("Simulated", hairs("Ink brush, full", 34.0, Sheet::Cartridge, Bundle { load: 0.9, body: 0.15, ..ink }));
    add("Simulated", hairs("Ink brush, going dry", 34.0, Sheet::Cartridge, ink));
    add("Simulated", hairs("Dry brush, blending", 50.0, Sheet::Canvas, Bundle { load: 0.0, wet: 1.0, count: 110, ..hog }));

    let water = |name: &str, size, sheet, water| Brush {
        size,
        sheet,
        grain: 0.5,
        smoothing: 0.15,
        blend: BlendMode::Multiply,
        size_pressure: 0.6,
        water,
        ..base(name, EngineKind::Water)
    };
    let plain = Wash::default();
    add("Simulated", water("Watercolour round", 40.0, Sheet::Cartridge, plain));
    add("Simulated", water("Watercolour wash", 110.0, Sheet::Rough, Wash { water: 1.0, pigment: 0.5, grains: 0.7, dries: 20.0, ..plain }));
    add(
        "Simulated",
        water("Watercolour, damp paper", 50.0, Sheet::Rough, Wash { damp: 0.8, pigment: 0.9, rim: 0.2, dries: 20.0, ..plain }),
    );
    add("Simulated", water("Watercolour, clear water", 40.0, Sheet::Cartridge, Wash { water: 1.0, pigment: 0.0, ..plain }));
    add("Simulated", water("Watercolour, dry brush", 46.0, Sheet::Rough, Wash { water: 0.12, pigment: 1.0, ..plain }));

    let pen = |name: &str, size, angle, nib| Brush {
        size,
        angle,
        sheet: Sheet::Smooth,
        grain: 0.5,
        smoothing: 0.25,
        nib,
        ..base(name, EngineKind::Nib)
    };
    let dip = Quill { holds: 6.0, ..Quill::default() };
    add("Simulated", pen("Dip pen, flexible", 18.0, 60.0, dip));
    add("Simulated", pen("Dip pen, broad edge", 22.0, -40.0, Quill { cut: Cut::Broad, fine: 0.12, feed: 2.5, holds: 12.0, ..dip }));
    add("Simulated", pen("Fountain pen", 6.0, 60.0, Quill { cut: Cut::Ball, feed: 0.45, holds: 0.0, dark: 0.45, ..dip }));
    let soft = Brush { sheet: Sheet::Cartridge, ..pen("Pen on blotting paper", 14.0, 60.0, Quill { soaks: 0.9, holds: 0.0, ..dip }) };
    add("Simulated", soft);

    // ---- Erasers ----
    add("Erase", Brush { size: 30.0, hardness: 0.95, spacing: 0.08, size_pressure: 0.4, erase: true, ..base("Hard eraser", Stamp) });
    add(
        "Erase",
        Brush { size: 80.0, hardness: 0.0, flow: 0.5, spacing: 0.08, flow_pressure: 0.85, erase: true, ..base("Soft eraser", Stamp) },
    );

    out
}

pub fn all() -> Vec<Brush> {
    catalog().into_iter().map(|p| p.brush).collect()
}

pub fn by_name(name: &str) -> Option<Brush> {
    all().into_iter().find(|b| b.name == name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn names_are_unique_and_settings_sane() {
        let all = all();
        let names: HashSet<_> = all.iter().map(|b| b.name.clone()).collect();
        assert_eq!(names.len(), all.len());
        for b in &all {
            assert!(b.size >= 1.0 && b.size <= 1000.0, "{}", b.name);
            assert!((0.0..=1.0).contains(&b.opacity) && (0.0..=1.0).contains(&b.flow), "{}", b.name);
            assert!(b.spacing > 0.0 && b.roundness > 0.0, "{}", b.name);
        }
    }
}
