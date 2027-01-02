//! The vector tools' part of the option bar.

use super::asks::Ask;
use super::*;
use crate::app::panels::paint_gradient;
use crate::gradient::{Mix, Stop};
use crate::tools::OUTLINE_WIDTHS;
use crate::vector::{Align, Combine, Corners, Dash, Ends, Line, LineBrush, Paint, Pattern, SMALL, Style, Wash, rgba};

fn width_box(value: &mut f32) -> egui::DragValue<'_> {
    egui::DragValue::new(value).range(OUTLINE_WIDTHS).speed(0.1).max_decimals(1).suffix(" px")
}

/// Paths that are being given fewer nodes or round corners, and how they were
/// before.
pub struct Simpler {
    ids: Vec<u64>,
    was: Arc<Vector>,
    now: Arc<Vector>,
    near: f32,
    round: f32,
}

/// How many nodes some shapes have.
fn nodes(vector: &Vector, ids: &[u64]) -> usize {
    ids.iter().filter_map(|id| vector.get(*id)).flat_map(|o| o.paths()).map(|p| p.nodes.len()).sum()
}

/// How large a repeating picture is, how it is turned and how solid.
fn pattern_numbers(ui: &mut egui::Ui, pattern: &mut Pattern) {
    let [a, b, ..] = pattern.map.0;
    let (from, at) = (pattern.map.apply(Vec2::ZERO), vec2(a, b));
    let mut size = at.length() * 100.0;
    let was = size;
    if ui.add(egui::DragValue::new(&mut size).range(1.0..=10_000.0).speed(0.5).max_decimals(0).prefix("Size ").suffix("%")).changed() {
        let k = size / was.max(1e-3);
        pattern.map = pattern.map.then(&Affine::about(from, Affine::scale(k, k)));
    }
    let mut angle = at.angle().to_degrees();
    let was = angle;
    if ui.add(egui::DragValue::new(&mut angle).speed(0.5).max_decimals(1).prefix("Turned ").suffix("°")).changed() {
        pattern.map = pattern.map.then(&Affine::about(from, Affine::rotate((angle - was).to_radians())));
    }
    let mut solid = pattern.opacity * 100.0;
    if ui.add(egui::DragValue::new(&mut solid).range(0.0..=100.0).max_decimals(0).prefix("Opacity ").suffix("%")).changed() {
        pattern.opacity = solid / 100.0;
    }
}

/// A name that is not too long for the bar.
fn shortened(name: &str) -> String {
    if name.chars().count() <= 18 { name.to_owned() } else { format!("{}…", name.chars().take(17).collect::<String>()) }
}

impl App {
    // ---------------------------------------------------------- interface

    /// A little square of a colour, or of none.
    fn color_chip(&self, ui: &mut egui::Ui, paint: Option<&Paint>, sense: Sense) -> egui::Response {
        let (rect, response) = ui.allocate_exact_size(Vec2::splat(16.0), sense);
        let painter = ui.painter();
        match paint {
            Some(Paint::Flat(c)) => {
                painter.rect_filled(rect, 2.0, self.on_screen(rgba(*c)));
            }
            Some(Paint::Wash(wash)) => paint_gradient(painter, rect, &wash.stops(), wash.mix),
            Some(Paint::Pattern(pattern)) => {
                let side = rect.width() / SMALL as f32;
                for (i, [r, g, b, a]) in pattern.picture.small.iter().enumerate() {
                    let at = rect.min + vec2((i % SMALL) as f32, (i / SMALL) as f32) * side;
                    painter.rect_filled(Rect::from_min_size(at, Vec2::splat(side)), 0.0, Color32::from_rgba_unmultiplied(*r, *g, *b, *a));
                }
            }
            None => {
                // Nothing there: a box with a stroke through it.
                painter.rect_filled(rect, 2.0, Color32::from_gray(60));
                painter.line_segment([rect.left_bottom(), rect.right_top()], egui::Stroke::new(1.5, Color32::from_rgb(220, 70, 70)));
            }
        }
        let edge = if response.hovered() && sense.senses_click() { Color32::WHITE } else { Color32::from_black_alpha(160) };
        painter.rect_stroke(rect, 2.0, egui::Stroke::new(1.0, edge), egui::StrokeKind::Inside);
        response
    }

    /// A little square of the gradient tool's gradient, to click.
    fn wash_chip(&self, ui: &mut egui::Ui) -> egui::Response {
        let o = &self.tools.gradient;
        let stops: Vec<Stop> = o.stops(self.tools.fg, self.tools.bg, self.ui.gradients.get(self.ui.gradient));
        let wash = Paint::Wash(Wash::new(
            o.shape,
            o.repeat,
            if stops.is_empty() { Mix::Plain } else { o.mix },
            &stops,
            Vec2::ZERO,
            vec2(1.0, 0.0),
        ));
        self.color_chip(ui, Some(&wash), Sense::click())
    }

    /// What an outline is drawn with. Gives the change that is asked for.
    fn line_menu(&self, ui: &mut egui::Ui, now: Option<&LineBrush>) -> Option<Option<LineBrush>> {
        let mut out = None;
        let name = now.map_or("Plain line".to_owned(), |b| shortened(&b.brush.name));
        ui.menu_button(format!("{name} ⏷"), |ui| {
            if ui.selectable_label(now.is_none(), "Plain line").clicked() {
                out = Some(None);
                ui.close();
            }
            let hand = &self.tools.brush;
            let can = !hand.is_direct();
            let text = format!("The brush in hand: {}", hand.name);
            let pick =
                ui.add_enabled(can, egui::Button::new(text)).on_disabled_hover_text("This brush only works on paint that is there already");
            if pick.clicked() {
                out = Some(LineBrush::of(hand, now.is_some_and(|b| b.taper)));
                ui.close();
            }
            ui.separator();
            let mut taper = now.is_some_and(|b| b.taper);
            let tick = ui.add_enabled(now.is_some(), egui::Checkbox::new(&mut taper, "Lighter at the ends"));
            if tick.on_hover_text("The brush presses lightly at both ends of a line and hardest in the middle").changed() {
                out = now.map(|b| Some(LineBrush { taper, ..b.clone() }));
            }
        })
        .response
        .on_hover_text("What the outline is drawn with. Pick a brush with the brush tool first.");
        out
    }

    /// The menu that gives paths fewer nodes and round corners, with the image
    /// showing what comes of it. Opened again, it goes on from where it was left.
    fn smooth_menu(&mut self, ui: &mut egui::Ui, di: usize, p: Picked, ids: &[u64]) {
        let config = egui::containers::menu::MenuConfig::new().close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
        let button = egui::containers::menu::MenuButton::new("Smooth ⏷").config(config);
        let (response, _) = button.ui(ui, |ui| {
            let Some(now) = self.docs[di].doc.vector_of(p.layer).cloned() else { return };
            if self.simpler.as_ref().is_none_or(|s| s.ids != ids || !Arc::ptr_eq(&s.now, &now)) {
                self.simpler = Some(Simpler { ids: ids.to_vec(), was: now.clone(), now, near: 0.0, round: 0.0 });
            }
            let Some(s) = self.simpler.as_mut() else { return };
            ui.set_min_width(230.0);
            ui.label(RichText::new(format!("{} nodes, {} before", nodes(&s.now, ids), nodes(&s.was, ids))).weak());
            let mut changed = false;
            let rows = [
                ("Fewer nodes", &mut s.near, 20.0, "How far a path may be from where it was. The further, the fewer nodes it needs."),
                ("Round corners", &mut s.round, 1000.0, "The radius of its corners. They are as round as there is room for."),
            ];
            for (name, value, most, tip) in rows {
                ui.label(name);
                let slider = egui::Slider::new(value, 0.0..=most).logarithmic(true).smallest_positive(0.1).max_decimals(1).suffix(" px");
                changed |= ui.add(slider).on_hover_text(tip).changed();
            }
            if changed {
                let (was, near, round) = (s.was.clone(), s.near, s.round);
                let d = &mut self.docs[di].doc;
                d.edit_vector_coalesced(p.layer, "Smooth paths", 0x7369_6d70_0000_0000 ^ p.object, |v| {
                    *v = (*was).clone();
                    v.simplify(ids, near);
                    v.round(ids, round);
                });
                s.now = d.vector_of(p.layer).cloned().unwrap_or(was);
                if let Some(picked) = &mut self.picked {
                    picked.node = None;
                }
            }
        });
        response.on_hover_text("Fewer nodes for a path that runs nearly the same way, and round corners");
    }

    /// The dashes, ends and corners of an outline. Gives them changed.
    fn dash_menu(&self, ui: &mut egui::Ui, now: Line, brushed: bool) -> Line {
        let mut line = now;
        let name = |line: &Line| Dash::usual(line.ends).iter().find(|(_, d)| *d == line.dash).map_or("Own dashes", |d| d.0);
        ui.menu_button(format!("{} ⏷", if now.dash.is_whole() { "Whole" } else { name(&now) }), |ui| {
            for (name, dash) in Dash::usual(line.ends) {
                if ui.selectable_label(line.dash == dash, name).clicked() {
                    line.dash = dash;
                }
            }
            let mut lengths = line.dash.lengths().to_vec();
            if !lengths.is_empty() {
                ui.horizontal(|ui| {
                    for (i, v) in lengths.iter_mut().enumerate() {
                        let tip = if i % 2 == 0 {
                            "How long the line is drawn, in widths of it"
                        } else {
                            "How long it is left out, in widths of it"
                        };
                        ui.add(egui::DragValue::new(v).range(0.0..=100.0).speed(0.05).max_decimals(1)).on_hover_text(tip);
                    }
                });
                if lengths != line.dash.lengths() {
                    // One with no gaps would be whole, and the numbers gone.
                    if lengths.iter().skip(1).step_by(2).all(|v| *v < 0.1) {
                        lengths[1] = 0.1;
                    }
                    line.dash = Dash::new(&lengths);
                }
                ui.add(egui::DragValue::new(&mut line.shift).range(-1000.0..=1000.0).speed(0.05).max_decimals(1).prefix("Begin at "))
                    .on_hover_text("How far into its dashes the line begins, in widths of it");
            }
            ui.add_enabled_ui(!brushed, |ui| {
                ui.separator();
                for ends in Ends::ALL {
                    if ui.selectable_label(line.ends == ends, ends.name()).clicked() && line.ends != ends {
                        // The usual dashes look the same with any ends.
                        let usual = Dash::usual(line.ends).iter().position(|(_, d)| *d == line.dash);
                        line.ends = ends;
                        line.dash = usual.map_or(line.dash, |i| Dash::usual(ends)[i].1);
                    }
                }
                ui.separator();
                for corners in Corners::ALL {
                    if ui.selectable_label(line.corners == corners, corners.name()).clicked() {
                        line.corners = corners;
                    }
                }
            });
        })
        .response
        .on_hover_text("Dashes, and what the ends and corners of the outline look like");
        line
    }

    /// Pictures that repeat, for the shapes that are picked. Gives what is
    /// asked for, or changes the one that is there.
    fn pattern_menu(&self, ui: &mut egui::Ui, style: &mut Style) -> Option<Ask> {
        let mut ask = None;
        ui.menu_button("Pattern ⏷", |ui| {
            let mut pick = |ui: &mut egui::Ui, can: bool, text: &str, tip: &str, from: Ask| {
                if ui.add_enabled(can, egui::Button::new(text)).on_hover_text(tip).on_disabled_hover_text(tip).clicked() {
                    ask = Some(from);
                    ui.close();
                }
            };
            let selected = self.active_doc().is_some_and(|d| d.selection().is_some());
            pick(
                ui,
                self.clipboard.is_some(),
                "What was copied",
                "Copy part of an image first, here or in another one",
                Ask::PatternCopied,
            );
            pick(ui, selected, "What is selected", "Select the part of the image that is to repeat first", Ask::PatternSelected);
            pick(ui, true, "A picture…", "From a file. GIMP's patterns (.pat) will do too.", Ask::PatternFile);
            let paint = if super::wash::on_line(style) { &mut style.stroke } else { &mut style.fill };
            if let Some(Paint::Pattern(pattern)) = paint {
                ui.separator();
                pattern_numbers(ui, pattern);
                ui.label(RichText::new("The gradient tool moves it by its corner and sides.").weak().small());
            }
        })
        .response
        .on_hover_text("Fill the shape with a picture that repeats, or paint its outline with it if it is not filled");
        ask
    }

    /// The vector tools' part of the option bar.
    pub(in crate::app) fn vector_options(&mut self, ui: &mut egui::Ui) {
        let tool = self.tools.tool;
        let fg = self.tools.fg;
        if tool.draws_shape() {
            // How the next shape will be painted.
            let was = self.tools.vector;
            let mut o = was;
            let style = self.tools.shape_style();
            ui.checkbox(&mut o.fill, "Fill").on_hover_text("Fill new shapes with the foreground colour");
            self.color_chip(ui, style.fill.as_ref(), Sense::hover());
            ui.checkbox(&mut o.outline, "Outline").on_hover_text(
                "Draw a line round new shapes: in the foreground colour, or in the background colour if the shape is filled as well",
            );
            self.color_chip(ui, style.stroke(), Sense::hover());
            ui.add_enabled(style.stroke().is_some(), width_box(&mut o.width)).on_hover_text("How wide the outline is");
            if style.stroke.is_some()
                && let Some(line) = self.line_menu(ui, style.brush.as_ref())
            {
                if line.is_some() && !o.brush {
                    o.width = self.tools.brush.size;
                }
                o.brush = line.is_some();
                o.taper = line.is_some_and(|b| b.taper);
            }
            if style.stroke.is_some() {
                o.line = self.dash_menu(ui, o.line, o.brush);
            }
            // A shape is filled or outlined or both: taking one away leaves the other.
            if !o.fill && !o.outline {
                if was.fill {
                    o.outline = true;
                } else {
                    o.fill = true;
                }
            }
            self.tools.vector = o;
            ui.separator();
            if tool == Tool::Pen {
                let drawing = self.pen.is_some();
                let finish = ui.add_enabled(drawing, egui::Button::new("Finish")).on_hover_text("End the path here  (Enter)").clicked();
                let cancel = ui.add_enabled(drawing, egui::Button::new("Cancel")).on_hover_text("Give the path up  (Esc)").clicked();
                if finish {
                    self.pen_finish();
                } else if cancel {
                    self.pen_cancel();
                }
            } else {
                let o = &mut self.tools.vector;
                if tool == Tool::ShapeStar {
                    ui.add(egui::DragValue::new(&mut o.points).range(3..=100).speed(0.05).suffix(" points"))
                        .on_hover_text("How many points or corners it has");
                    let mut depth = o.depth * 100.0;
                    let box_ = egui::DragValue::new(&mut depth).range(0.0..=95.0).speed(0.5).max_decimals(0).prefix("Depth ").suffix("%");
                    if ui.add(box_).on_hover_text("How deep it goes in between the points. 0% is a polygon.").changed() {
                        o.depth = depth / 100.0;
                    }
                }
                if tool != Tool::ShapeOval {
                    ui.add(
                        egui::DragValue::new(&mut o.round).range(0.0..=5000.0).speed(0.3).max_decimals(1).prefix("Round ").suffix(" px"),
                    )
                    .on_hover_text("How far the corners are rounded: the radius");
                }
                ui.checkbox(&mut self.tools.shape_from_center, "From centre")
                    .on_hover_text("Draw shapes outwards from where the drag began  (Alt)");
            }
            return;
        }

        if tool == Tool::Divide {
            ui.label("Gap");
            ui.add(egui::DragValue::new(&mut self.tools.vector.gap).range(0.0..=500.0).speed(0.2).max_decimals(1).suffix(" px"))
                .on_hover_text("The room left between the parts");
            return;
        }

        // The shape that is picked, and what can be done with it.
        let picked = self.active_doc_index().and_then(|di| picked_object(self.picked, &self.docs[di].doc).map(|(p, v, o)| (di, p, v, o)));
        let Some((di, p, v, o)) = picked else {
            let hint = if tool == Tool::Nodes { "Click a path to work on its nodes" } else { "Click a shape to pick it" };
            ui.label(RichText::new(hint).weak());
            return;
        };
        let was = o.style.clone();
        let ids = self.picks();
        let several = ids.len() > 1;
        let open = v.are_open(&ids);
        let simple = ids.iter().filter_map(|id| v.get(*id)).any(|o| o.paths().iter().any(|p| p.nodes.len() > 2))
            || self.simpler.as_ref().is_some_and(|s| s.ids == ids && std::ptr::eq(&*s.now, v));
        let (can_group, can_ungroup) = (v.can_group(&ids), v.can_ungroup(&ids));
        let text = o.text().map(|_| v.host(o).is_some());
        let path = o.path().map(|path| (path.closed, path.nodes.len()));
        let joined = matches!(o.kind, Kind::Joined(_));
        let node = p.node.and_then(|i| o.path()?.nodes.get(i).copied());
        let mut style = was.clone();
        let mut ask = None;

        let mut fill = was.fill.is_some();
        ui.checkbox(&mut fill, "Fill");
        let chip = self.color_chip(ui, was.fill.as_ref(), Sense::click());
        if chip.on_hover_text("Click to fill the shape with the foreground colour").clicked() {
            style.fill = Some(fg.into());
        } else if fill != was.fill.is_some() {
            style.fill = fill.then(|| fg.into());
        }
        if self
            .wash_chip(ui)
            .on_hover_text(
                "Click to fill the shape with the gradient the gradient tool is set to. That tool also lays it: drag over the shape.",
            )
            .clicked()
        {
            ask = Some(Ask::Wash { line: false });
        }
        let mut outline = was.stroke.is_some();
        ui.checkbox(&mut outline, "Outline");
        let chip = self.color_chip(ui, was.stroke.as_ref(), Sense::click());
        if chip.on_hover_text("Click to outline the shape in the foreground colour").clicked() {
            style.stroke = Some(fg.into());
        } else if outline != was.stroke.is_some() {
            style.stroke = outline.then(|| fg.into());
        }
        if self
            .wash_chip(ui)
            .on_hover_text(
                "Click to paint the outline with the gradient the gradient tool is set to. That tool also lays it: drag over the shape.",
            )
            .clicked()
        {
            ask = Some(Ask::Wash { line: true });
        }
        ui.add_enabled(style.stroke.is_some(), width_box(&mut style.width)).on_hover_text("How wide the outline is");
        if style.stroke.is_some() {
            if let Some(line) = self.line_menu(ui, was.brush.as_ref()) {
                if let (None, Some(line)) = (&was.brush, &line) {
                    style.width = line.brush.size / o.matrix.stretch().max(1e-3);
                }
                style.brush = line;
            }
            style.line = self.dash_menu(ui, was.line, was.brush.is_some());
            let tip = "Make a shape of the outline, with nodes along both of its sides, filled with the outline's colour";
            let button = ui.add_enabled(was.brush.is_none(), egui::Button::new("To shape"));
            if button.on_hover_text(tip).on_disabled_hover_text("Only a plain line has sides to make a shape of").clicked() {
                ask = Some(Ask::Outline);
            }
        }
        ask = ask.or(self.pattern_menu(ui, &mut style));
        if style.fill.is_none() && style.stroke.is_none() {
            if text.is_some() {
                // Letters are filled or outlined: taking the one away leaves
                // the other, in the colour they had.
                if was.fill.is_some() {
                    style.stroke = was.fill.clone();
                } else {
                    style.fill = was.stroke.clone();
                }
            } else {
                ui.label(RichText::new("not painted").weak()).on_hover_text(
                    "With neither, the path is not painted. It shows as a dashed line while these tools or the text tool are in use: \
                     a guide, or a line for text to run along.",
                );
            }
        }
        ui.separator();
        if several {
            ui.label(RichText::new(format!("{} shapes", ids.len())).weak());
        }
        ui.menu_button("Combine ⏷", |ui| {
            for how in Combine::ALL {
                if ui.add_enabled(several, egui::Button::new(how.name())).on_hover_text(how.description()).clicked() {
                    ask = Some(Ask::Combine(how));
                    ui.close();
                }
            }
            ui.separator();
            let (text, tip) = if several {
                ("Join ends", "One path of these open ones, each joined to the next by the ends that are nearest")
            } else {
                ("Close the path", "Join the path's last node to its first")
            };
            if ui.add_enabled(open, egui::Button::new(text)).on_hover_text(tip).clicked() {
                ask = Some(Ask::JoinEnds);
                ui.close();
            }
        })
        .response
        .on_hover_text(
            "Make one shape of several. Shift+click picks another shape as well; a box dragged from an empty place picks those inside it.",
        );
        if simple {
            self.smooth_menu(ui, di, p, &ids);
        }
        if can_group && ui.button("Group").on_hover_text("Pick and move them as one from now on  (Ctrl+G)").clicked() {
            ask = Some(Ask::Group);
        }
        if can_ungroup
            && ui
                .button("Ungroup")
                .on_hover_text("Each by itself again  (Ctrl+Shift+G). Double-click picks one shape of a group.")
                .clicked()
        {
            ask = Some(Ask::Ungroup);
        }
        ui.menu_button("Line up ⏷", |ui| {
            for how in Align::ALL {
                if how == Align::Top || how == Align::SpreadAcross {
                    ui.separator();
                }
                if ui.button(how.name()).clicked() {
                    ask = Some(Ask::Align(how));
                    ui.close();
                }
            }
        })
        .response
        .on_hover_text(if several {
            "Line the shapes up with one another"
        } else {
            "Line the shape up with the edges of the image"
        });
        if ui.button("Raise").on_hover_text("Put the shape over the one above it").clicked() {
            ask = Some(Ask::Raise);
        }
        if ui.button("Lower").on_hover_text("Put the shape under the one below it").clicked() {
            ask = Some(Ask::Lower);
        }
        if ui.button("Duplicate").on_hover_text("Another of the same, a little aside").clicked() {
            ask = Some(Ask::Duplicate);
        }
        if ui.button("Delete").on_hover_text("Take the shape away  (Del)").clicked() {
            ask = Some(Ask::Delete);
        }
        if joined && !several {
            ui.separator();
            let tip = "Make a shape of each of its lines, whose nodes can be worked on. Holes are filled then.";
            if ui.button("Take apart").on_hover_text(tip).clicked() {
                ask = Some(Ask::TakeApart);
            }
        }
        if let Some(on_path) = text.filter(|_| !several) {
            ui.separator();
            if ui.button("Edit text").on_hover_text("Change what the text says and how it is set  (double-click it)").clicked() {
                ask = Some(Ask::EditText);
            }
            let tip = "Make shapes of the letters, to be worked on node by node. What they say can no longer be changed then.";
            if ui.button("To shapes").on_hover_text(tip).clicked() {
                ask = Some(Ask::Letters);
            }
            if on_path && ui.button("Off the path").on_hover_text("Set the text in straight lines again").clicked() {
                ask = Some(Ask::OffPath);
            }
        }
        if tool == Tool::Nodes
            && let Some((closed, count)) = path
        {
            ui.separator();
            if let Some(node) = node {
                let plain = node.is_corner() && node.before == [0.0; 2] && node.after == [0.0; 2];
                let (text, tip) = if plain {
                    ("Make smooth", "Run the path through the node in a curve  (double-click the node)")
                } else {
                    ("Make corner", "Let the path turn a corner at the node  (double-click the node)")
                };
                if ui.button(text).on_hover_text(tip).clicked() {
                    ask = Some(Ask::ToggleSmooth);
                }
                let cut =
                    ui.button("Cut here").on_hover_text("Cut the path at the node: a closed one is opened there, an open one becomes two");
                if cut.clicked() {
                    ask = Some(Ask::CutHere);
                }
                if ui.button("Delete node").on_hover_text("Take the node off the path  (Del)").clicked() {
                    ask = Some(Ask::DeleteNode);
                }
            } else {
                ui.label(RichText::new(format!("{count} nodes")).weak());
            }
            let (text, tip) = if closed {
                ("Open path", "Take away the side that joins the last node to the first")
            } else {
                ("Close path", "Join the last node to the first")
            };
            if ui.button(text).on_hover_text(tip).clicked() {
                ask = Some(Ask::ToggleClosed);
            }
            if ui.button("Reverse").on_hover_text("Run the path the other way: text set along it changes sides").clicked() {
                ask = Some(Ask::Reverse);
            }
        }

        if style != was {
            // One step for a number dragged, another for each thing changed.
            let what = [
                style.fill != was.fill,
                style.stroke != was.stroke,
                style.width != was.width,
                style.brush != was.brush,
                style.line != was.line,
            ];
            let bits = what.iter().rev().fold(0, |bits, w| bits << 1 | *w as u64);
            let key = 0x7374_796c_0000_0000 ^ (p.object << 8) ^ bits;
            self.docs[di].doc.edit_vector_coalesced(p.layer, "Shape style", key, |v| {
                // What was changed changes for all of them, and nothing else.
                for id in &ids {
                    let Some(o) = v.get_mut(*id) else { continue };
                    let now = o.style.clone();
                    let pick = |changed: bool, new: &Option<Paint>, old: Option<Paint>| if changed { new.clone() } else { old };
                    o.style = Style {
                        fill: pick(what[0], &style.fill, now.fill),
                        stroke: pick(what[1], &style.stroke, now.stroke),
                        width: if what[2] { style.width } else { now.width },
                        brush: if what[3] { style.brush.clone() } else { now.brush },
                        line: if what[4] { style.line } else { now.line },
                    };
                }
            });
        }
        if let Some(ask) = ask {
            self.vector_ask(ask);
        }
    }
}
