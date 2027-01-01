//! The Tiles panel: sets of tiles to pick from, and what can be done to
//! them.

use super::{App, Cmd, dialogs};
use crate::document::{DocId, Document};
use crate::grid::{Grid, Laid, Lean, fair_side};
use crate::ground::{self, Edge, Lies};
use crate::terrain;
use crate::tilemap::{Block, Cell, TILE_SIDES, Tileset};
use crate::tiles::{IRect, TileLayer};
use crate::tools::Joining;
use crate::tools::{Tool, ToolTab};
use eframe::egui::{self, Color32, Pos2, Rect, RichText, Sense, Stroke, pos2, vec2};
use std::sync::Arc;

/// A set's tiles as one texture.
pub struct TileSheet {
    pub(super) doc: DocId,
    set: Arc<Tileset>,
    columns: i32,
    texture: egui::TextureHandle,
}

impl TileSheet {
    /// Draw a tile as a cell shows it. The corners go round from the top
    /// left.
    pub fn paint(&self, painter: &egui::Painter, cell: Cell, corners: [Pos2; 4], tint: Color32) {
        let Some(tile) = cell.tile().filter(|&t| t < self.set.tiles.len()) else { return };
        let (w, h) = (self.set.w as f32, self.set.h as f32);
        let [tw, th] = self.texture.resolution().map(|v| v as f32);
        let at = vec2((tile as i32 % self.columns) as f32 * w, (tile as i32 / self.columns) as f32 * h);
        let flags = cell.flags();
        let uv = |x: f32, y: f32| {
            let x = if flags & Cell::FLIP_X != 0 { 1.0 - x } else { x };
            let y = if flags & Cell::FLIP_Y != 0 { 1.0 - y } else { y };
            let (x, y) = if flags & Cell::SWAP != 0 { (y, x) } else { (x, y) };
            // A hair inside, so that nothing of the next tile gets in.
            let inside = |v: f32, side: f32| (v * side).clamp(0.01, side - 0.01);
            pos2((at.x + inside(x, w)) / tw, (at.y + inside(y, h)) / th)
        };
        let mut mesh = egui::Mesh::with_texture(self.texture.id());
        for (pos, uv) in corners.into_iter().zip([uv(0.0, 0.0), uv(1.0, 0.0), uv(1.0, 1.0), uv(0.0, 1.0)]) {
            mesh.vertices.push(egui::epaint::Vertex { pos, uv, color: tint });
        }
        mesh.add_triangle(0, 1, 2);
        mesh.add_triangle(0, 2, 3);
        painter.add(egui::Shape::mesh(mesh));
    }
}

/// What tiles of a size are wanted for.
enum TilesFor {
    NewLayer,
    ActiveLayer,
    /// A picture that was read from a file.
    Picture {
        name: String,
        picture: TileLayer,
    },
}

/// Asking how large tiles are to be.
pub struct TileSizeDialog {
    doc: DocId,
    form: TileForm,
    what: TilesFor,
}

/// The kinds of grid that can be asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Shape {
    Squares,
    Diamonds,
    /// Hexagons that stand on a point, and those that lie on a side.
    Standing,
    Lying,
}

impl Shape {
    const ALL: [(Shape, &'static str, &'static str); 4] = [
        (Shape::Squares, "Boxes", "A plain grid"),
        (Shape::Diamonds, "Isometric", "Diamonds, for ground seen from above at an angle"),
        (Shape::Standing, "⬢ Hexes", "Hexagons standing on a point, in rows"),
        (Shape::Lying, "⬣ Hexes", "Hexagons lying on a side, in columns"),
    ];
}

/// Tiles and the grid for them, as they are asked for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct TileForm {
    shape: Shape,
    cell: [i32; 2],
    /// A hexagon's upright (or level) sides.
    side: i32,
    /// How far tiles stand up over their cell.
    taller: i32,
}

impl Default for TileForm {
    fn default() -> Self {
        Self { shape: Shape::Squares, cell: [16, 16], side: 8, taller: 0 }
    }
}

impl TileForm {
    fn choose(&mut self, shape: Shape) {
        self.shape = shape;
        let w = self.cell[0].max(4);
        self.cell = match shape {
            Shape::Diamonds => [w, w / 2],
            _ => [w, w],
        };
        self.side = fair_side(w);
        self.even();
    }

    /// Make the numbers ones that come out in whole pixels.
    fn even(&mut self) {
        let even = |v: &mut i32| *v = (*v + 1) / 2 * 2;
        let [w, h] = &mut self.cell;
        let along = match self.shape {
            Shape::Squares => return,
            Shape::Diamonds => {
                even(w);
                even(h);
                return;
            }
            Shape::Standing => {
                even(w);
                *h
            }
            Shape::Lying => {
                even(h);
                *w
            }
        };
        self.side = self.side.clamp(1, (along - 2).max(1));
        self.side -= (along - self.side) % 2;
        if self.side < 1 {
            self.side += 2;
        }
    }

    /// The size of the tiles.
    fn size(&self) -> [i32; 2] {
        [self.cell[0], (self.cell[1] + self.taller).min(*TILE_SIDES.end())]
    }

    fn grid(&self) -> Grid {
        let lean = match self.shape {
            Shape::Squares => Lean::Square,
            Shape::Diamonds => Lean::Rows(0),
            Shape::Standing => Lean::Rows(self.side),
            Shape::Lying => Lean::Columns(self.side),
        };
        Grid { cell: self.cell, lean }
    }

    fn ui(&mut self, ui: &mut egui::Ui) {
        let before = *self;
        let sides = if self.shape == Shape::Squares { TILE_SIDES } else { 4..=*TILE_SIDES.end() };
        ui.horizontal_wrapped(|ui| {
            for (shape, name, tip) in Shape::ALL {
                if ui.selectable_label(self.shape == shape, name).on_hover_text(tip).clicked() && self.shape != shape {
                    self.choose(shape);
                }
            }
        });
        ui.horizontal(|ui| {
            ui.label("Cells of");
            ui.add(egui::DragValue::new(&mut self.cell[0]).range(sides.clone()).suffix(" px"));
            ui.label("×");
            ui.add(egui::DragValue::new(&mut self.cell[1]).range(sides).suffix(" px"));
        });
        ui.horizontal(|ui| {
            for w in [8, 16, 24, 32, 48, 64, 128] {
                let [w, h] = if self.shape == Shape::Diamonds { [w * 2, w] } else { [w, w] };
                let name = if w == h { format!("{w}²") } else { format!("{w}×{h}") };
                if w <= 128 && ui.small_button(name).clicked() {
                    self.cell = [w, h];
                    self.side = fair_side(w);
                }
            }
        });
        if matches!(self.shape, Shape::Standing | Shape::Lying) {
            if before.cell != self.cell && before.side == fair_side(before.cell[1]) {
                self.side = fair_side(self.cell[1]);
            }
            ui.horizontal(|ui| {
                ui.label(if self.shape == Shape::Standing { "Upright sides of" } else { "Level sides of" });
                ui.add(egui::DragValue::new(&mut self.side).range(1..=*TILE_SIDES.end()).suffix(" px"));
            });
        }
        ui.horizontal(|ui| {
            ui.label("Tiles taller than that by");
            ui.add(egui::DragValue::new(&mut self.taller).range(0..=256).suffix(" px"))
                .on_hover_text("For walls, trees and the like, which stand on their cell and hide some of what is behind them");
        });
        self.even();
    }
}

/// What the panel's buttons ask for.
#[derive(Clone, Copy)]
enum Change {
    Add,
    Duplicate,
    Delete,
    Move(i32),
    Mirror,
    Flip,
    Turn,
    DropUnused,
    DeleteSet,
    NewLayer,
    Terrain(TerrainChange),
}

/// What is to be done about the terrains of a set.
#[derive(Clone, Copy)]
enum TerrainChange {
    Outlined,
    Pieces,
    Starter,
    Empty,
    Delete(usize),
    Joins(usize, Option<u8>),
    Mix(Edge),
    EmptyGround,
    DeleteGround(usize),
    AddKind(usize),
    DeleteKind(usize, u8),
    Lies(usize, Option<Lies>),
}

impl TerrainChange {
    /// Whether what it makes can be painted with at once.
    fn lays(self) -> bool {
        matches!(self, TerrainChange::Outlined | TerrainChange::Pieces | TerrainChange::Mix(_))
    }
}

impl App {
    /// Bring the textures of an image's tiles up to date.
    pub(super) fn make_tile_sheets(&mut self, ctx: &egui::Context, di: usize) {
        let d = &self.docs[di].doc;
        let same = |s: &TileSheet| d.state.tilesets.iter().any(|t| Arc::ptr_eq(t, &s.set));
        self.tile_sheets.retain(|s| s.doc != d.id || same(s));
        let limit = ctx.input(|i| i.max_texture_side) as i32;
        for set in &d.state.tilesets {
            if self.tile_sheets.iter().any(|s| s.doc == d.id && Arc::ptr_eq(&s.set, set)) {
                continue;
            }
            let columns = set.sheet_columns();
            let sheet = set.sheet(columns);
            if sheet.width().max(sheet.height()) > limit {
                continue;
            }
            let rgba = match d.state.space.converter_to(&self.screen) {
                Some(convert) => convert.layer(&sheet).to_rgba8(),
                None => sheet.to_rgba8(),
            };
            let image = egui::ColorImage::from_rgba_unmultiplied([sheet.width() as usize, sheet.height() as usize], &rgba);
            let texture = ctx.load_texture("specks-tiles", image, egui::TextureOptions::NEAREST);
            self.tile_sheets.push(TileSheet { doc: d.id, set: set.clone(), columns, texture });
        }
    }

    pub(super) fn tile_sheet(&self, doc: DocId, set: &Arc<Tileset>) -> Option<&TileSheet> {
        self.tile_sheets.iter().find(|s| s.doc == doc && Arc::ptr_eq(&s.set, set))
    }

    /// The set the panel shows: that of the active layer if it is a
    /// tilemap, else the one picked last.
    fn shown_tileset<'a>(&self, d: &'a Document) -> Option<&'a Arc<Tileset>> {
        if let Some((_, set)) = d.active_map() {
            return Some(set);
        }
        self.ui.tileset.and_then(|id| d.state.tileset(id)).or(d.state.tilesets.first())
    }

    /// Have the tile tool place other tiles, and take it up.
    fn pick_tiles(&mut self, block: Block) {
        self.tools.block = block;
        self.tools.tool = Tool::Tiles;
        self.ui.tool_tab = ToolTab::Pixel;
        if self.tools.tile_mode == crate::tools::TileMode::Erase {
            self.tools.tile_mode = crate::tools::TileMode::Stamp;
        }
    }

    /// Mirror or turn the tiles that will be placed.
    pub(super) fn turn_block(&mut self, how: impl Fn(&Block, Lean) -> Block, quarter: bool) {
        let block = &self.tools.block;
        if block.is_empty() {
            self.notify("Pick a tile first");
            return;
        }
        let square = self.active_doc().and_then(|d| d.state.tileset(block.tileset)).is_none_or(|t| t.can_turn());
        if quarter && !square {
            self.notify("Only square tiles can be given a quarter turn");
            return;
        }
        let lean = self.active_doc().and_then(|d| d.state.tileset(block.tileset)).map_or(Lean::Square, |t| t.laid_on().lean);
        self.tools.block = how(&self.tools.block, lean);
    }

    /// The options of the tile tool, along the top.
    pub(super) fn tile_options(&mut self, ui: &mut egui::Ui) {
        for mode in crate::tools::TileMode::ALL {
            ui.selectable_value(&mut self.tools.tile_mode, mode, mode.name()).on_hover_text(mode.hint());
        }
        if self.tools.tile_mode == crate::tools::TileMode::Fill {
            ui.checkbox(&mut self.tools.pixel.contiguous, "Contiguous")
                .on_hover_text("Fill only cells that touch, not every one that holds the same");
        }
        ui.separator();
        self.turn_buttons(ui);
        ui.separator();
        ui.checkbox(&mut self.ui.tile_grid, "Tile grid");
    }

    fn turn_buttons(&mut self, ui: &mut egui::Ui) {
        let keys = self.keymap.labels();
        use crate::keymap::Action;
        let tip = |text: &str, action| match keys.get(&action).filter(|k| !k.is_empty()) {
            Some(k) => format!("{text}  ({k})"),
            None => text.to_owned(),
        };
        for (text, hint, action) in [
            ("Mirror", "Place the tiles mirrored left to right", Action::TileMirror),
            ("Flip", "Place the tiles upside down", Action::TileFlip),
            ("Turn", "Place the tiles a quarter turn further clockwise", Action::TileTurn),
        ] {
            if ui.button(text).on_hover_text(tip(hint, action)).clicked() {
                self.act(action);
            }
        }
    }

    pub(super) fn tiles_panel(&mut self, ui: &mut egui::Ui) {
        let Some(di) = self.active_doc_index() else {
            ui.weak("No image is open.");
            return;
        };
        self.make_tile_sheets(&ui.ctx().clone(), di);
        let d = &self.docs[di].doc;
        let on_map = d.active_map().is_some();
        let can_cut = d.active_layer().has_paint() && !on_map;
        let Some(set) = self.shown_tileset(d).cloned() else {
            ui.label("A tilemap layer is built from tiles: small pictures laid on a grid, each used as often as you like. Change a tile and it changes wherever it is used.");
            ui.add_space(6.0);
            if ui.button("New Tilemap Layer…").clicked() {
                self.ask_tile_size(false);
            }
            if ui.add_enabled(can_cut, egui::Button::new("Make Tilemap of Layer…")).clicked() {
                self.ask_tile_size(true);
            }
            if ui.button("Import Tileset…").clicked() {
                self.cmds.push(Cmd::ImportTiles);
            }
            return;
        };
        let (doc, id, count) = (d.id, set.id, set.tiles.len());
        let sets: Vec<(u64, String)> = d.state.tilesets.iter().map(|t| (t.id, t.name.clone())).collect();
        let uses = d.state.tile_uses(id);
        let used = d.state.tileset_used(id);
        let mut change = None;

        ui.horizontal(|ui| {
            if let Some((rid, text, focus)) = &mut self.ui.tileset_rename
                && *rid == id
            {
                let resp = ui.add(egui::TextEdit::singleline(text).desired_width(150.0));
                if std::mem::take(focus) {
                    resp.request_focus();
                }
                if resp.lost_focus() {
                    let (_, text, _) = self.ui.tileset_rename.take().unwrap();
                    if !ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                        self.docs[di].doc.rename_tileset(id, &text);
                    }
                }
            } else {
                ui.add_enabled_ui(!on_map, |ui| {
                    egui::ComboBox::from_id_salt("specks-tileset").selected_text(&set.name).width(150.0).show_ui(ui, |ui| {
                        for (other, name) in &sets {
                            if ui.selectable_label(*other == id, name).clicked() {
                                self.ui.tileset = Some(*other);
                            }
                        }
                    });
                })
                .response
                .on_disabled_hover_text("The set that the active layer is built from");
            }
            ui.weak(format!("{count} of {} × {}", set.w, set.h));
            ui.menu_button("Edit", |ui| {
                for (enabled, text, what) in [
                    (true, "New Layer With This Set", Change::NewLayer),
                    (uses.contains(&0), "Remove Unused Tiles", Change::DropUnused),
                    (!used, "Delete Tileset", Change::DeleteSet),
                ] {
                    if ui.add_enabled(enabled, egui::Button::new(text)).clicked() {
                        change = Some(what);
                        ui.close();
                    }
                }
                if ui.button("Rename…").clicked() {
                    self.ui.tileset_rename = Some((id, set.name.clone(), true));
                    ui.close();
                }
                ui.separator();
                if ui.button("New Tilemap Layer…").clicked() {
                    self.ask_tile_size(false);
                    ui.close();
                }
                if ui.add_enabled(can_cut, egui::Button::new("Make Tilemap of Layer…")).clicked() {
                    self.ask_tile_size(true);
                    ui.close();
                }
                ui.separator();
                if ui.button("Import Tileset…").clicked() {
                    self.cmds.push(Cmd::ImportTiles);
                    ui.close();
                }
                if ui.button("Export Tileset…").clicked() {
                    self.cmds.push(Cmd::Export(dialogs::ExportKind::Tileset(id)));
                    ui.close();
                }
            });
        });
        if !on_map {
            ui.weak("The active layer is not a tilemap. Pick one to place these on.");
        }

        // The tile that the buttons work on is the first of those in hand.
        let hand = Some(&self.tools.block).filter(|b| b.tileset == id);
        let picked = hand.and_then(|b| b.cells.iter().find_map(|c| c.tile())).filter(|t| *t < count);
        ui.horizontal(|ui| {
            for (enabled, text, tip, what) in [
                (true, "+", "Add a blank tile", Change::Add),
                (picked.is_some(), "Copy", "Add a copy of the picked tile, to make a variation of", Change::Duplicate),
                (picked.is_some(), "−", "Delete the picked tile. Cells that have it are left empty.", Change::Delete),
                (picked.is_some_and(|t| t > 0), "⬅", "Move the picked tile towards the start", Change::Move(-1)),
                (picked.is_some_and(|t| t + 1 < count), "➡", "Move the picked tile towards the end", Change::Move(1)),
            ] {
                if ui.add_enabled(enabled, egui::Button::new(text)).on_hover_text(tip).clicked() {
                    change = Some(what);
                }
            }
            ui.menu_button("Redraw", |ui| {
                ui.set_min_width(180.0);
                ui.weak("Changes the picked tile itself");
                for (enabled, text, what) in [
                    (picked.is_some(), "Mirrored", Change::Mirror),
                    (picked.is_some(), "Upside Down", Change::Flip),
                    (picked.is_some() && set.can_turn(), "Turned Clockwise", Change::Turn),
                ] {
                    if ui.add_enabled(enabled, egui::Button::new(text)).clicked() {
                        change = Some(what);
                        ui.close();
                    }
                }
            });
        });

        let hand = hand.cloned();
        if let Some(block) = self.tile_grid_ui(ui, doc, &set, hand.as_ref(), &uses) {
            self.pick_tiles(block);
        }
        ui.separator();
        if let Some(what) = self.terrains_ui(ui, di, &set, picked, hand.as_ref()) {
            change = Some(Change::Terrain(what));
        }
        ui.separator();
        ui.horizontal(|ui| {
            ui.label("Place");
            self.turn_buttons(ui);
        });
        ui.add_space(4.0);
        ui.label("Painting on the layer");
        let editing = &mut self.tools.tile_editing;
        ui.radio_value(&mut editing.grow, true, "makes new tiles")
            .on_hover_text("What you paint becomes a tile of its own, unless there is one like it already");
        ui.radio_value(&mut editing.grow, false, "changes the tile everywhere")
            .on_hover_text("Every cell that has the same tile changes with it");
        ui.add_enabled(editing.grow, egui::Checkbox::new(&mut editing.mirrored, "Count mirrored and turned tiles as alike"))
            .on_hover_text("Reuse a tile the other way round instead of making a new one");

        let Some(change) = change else { return };
        // Whatever the transform or text tool holds is settled first.
        self.apply_transform();
        self.apply_text();
        if let Change::Terrain(what) = change {
            self.change_terrain(di, &set, what, picked, hand.as_ref());
            return;
        }
        let d = &mut self.docs[di].doc;
        let mut now = None;
        match (change, picked) {
            (Change::Add, _) => now = d.add_tile(id, None),
            (Change::Duplicate, Some(t)) => now = d.add_tile(id, Some(t)),
            (Change::Delete, Some(t)) => {
                d.delete_tile(id, t);
                now = count.checked_sub(2).map(|last| t.min(last));
                if now.is_none() {
                    self.tools.block = Block::default();
                }
            }
            (Change::Move(by), Some(t)) => {
                let to = (t as i32 + by).clamp(0, count as i32 - 1) as usize;
                d.move_tile(id, t, to);
                now = Some(to);
            }
            (Change::Mirror, Some(t)) => {
                d.turn_tile(id, t, |c| c.flipped(false));
            }
            (Change::Flip, Some(t)) => {
                d.turn_tile(id, t, |c| c.flipped(true));
            }
            (Change::Turn, Some(t)) => {
                d.turn_tile(id, t, |c| c.turned(true));
            }
            (Change::DropUnused, _) => {
                d.drop_unused_tiles(id);
                self.tools.block = Block::default();
            }
            (Change::DeleteSet, _) => {
                d.delete_tileset(id);
            }
            (Change::NewLayer, _) => {
                d.add_tilemap(Ok(id));
            }
            _ => {}
        }
        if let Some(t) = now {
            self.tools.block = Block::one(id, Cell::of(t));
        }
    }

    /// The terrains of a set: which to lay, and what its tiles join.
    fn terrains_ui(
        &mut self,
        ui: &mut egui::Ui,
        di: usize,
        set: &Arc<Tileset>,
        tile: Option<usize>,
        hand: Option<&Block>,
    ) -> Option<TerrainChange> {
        let mut change = None;
        let lean = set.laid_on().lean;
        let hexagons = crate::grid::sides(lean).count_ones() == 6;
        let need = terrain::pieces(lean).len();
        let enough = hand.is_some_and(|b| b.cells.iter().filter(|c| c.tile().is_some()).count() == need);
        // What the tiles to start from have to join.
        let order = match lean {
            crate::grid::Lean::Square => {
                "In order: one on its own, one joined above and below, one joined left and right, one joined to all four sides but at no corner, and one joined all round. The other 42 are made from quarters of them."
            }
            _ if !hexagons => {
                "In order: one on its own, one joined at the upper right and lower left, one joined at the lower right and upper left, one joined to all four sides but at no corner, and one joined all round. The other 42 are made from quarters of them."
            }
            crate::grid::Lean::Rows(_) => {
                "In order: one on its own, one joined at the upper right, lower right and left, one joined at the other three sides, and one joined all round. The other 60 are made from pieces of them."
            }
            crate::grid::Lean::Columns(_) => {
                "In order: one on its own, one joined above, at the lower right and lower left, one joined at the other three sides, and one joined all round. The other 60 are made from pieces of them."
            }
        };
        let (from, to) = match need {
            4 => ("From Four Picked Tiles", "Four Tiles to Draw Over"),
            _ => ("From Five Picked Tiles", "Five Tiles to Draw Over"),
        };
        let picked = hand.map_or(0, |b| b.cells.iter().filter(|c| c.tile().is_some()).count());
        let most = ground::most_mixed(lean);
        let mixed = (2..=most).contains(&picked);
        let mix = format!(
            "For tiles that are all grass, all sand and so on: pick {}. Makes every tile in which they meet, the later ones lying over the earlier.",
            if most == 2 { "two of them".to_owned() } else { format!("two to {most} of them") }
        );
        let mix = mix.as_str();
        let line = crate::pixel::ink(&self.docs[di].doc.state.space, self.tools.fg);
        ui.horizontal(|ui| {
            ui.label("Terrains").on_hover_text("Tiles that choose themselves to join up as you paint with the tile tool's Terrain mode");
            ui.menu_button("New", |ui| {
                for (enabled, text, tip, what) in [
                    (tile.is_some(), "From the Picked Tile", "Fills with the tile and draws a line in the foreground colour round the edge of it all", TerrainChange::Outlined),
                    (enough, from, order, TerrainChange::Pieces),
                    (true, to, "Adds the tiles that a terrain can be made from, in the foreground and background colours. Draw on them, then pick them all.", TerrainChange::Starter),
                    (true, "Empty", "For tiles you have: pick each and mark what it joins", TerrainChange::Empty),
                ] {
                    if ui.add_enabled(enabled, egui::Button::new(text)).on_hover_text(tip).on_disabled_hover_text(tip).clicked() {
                        change = Some(what);
                        ui.close();
                    }
                }
                ui.separator();
                for (enabled, text, tip, what) in [
                    (mixed, "Ground of the Picked Tiles", mix, TerrainChange::Mix(Edge::Smooth)),
                    (mixed, "The Same with Rough Edges", mix, TerrainChange::Mix(Edge::Rough)),
                    (mixed, "The Same with a Line Between", "With a line in the foreground colour where they meet", TerrainChange::Mix(Edge::Line(line))),
                    (true, "Empty Ground", "For tiles you have in which kinds of ground meet: pick each and mark what lies where", TerrainChange::EmptyGround),
                ] {
                    if ui.add_enabled(enabled, egui::Button::new(text)).on_hover_text(tip).on_disabled_hover_text(tip).clicked() {
                        change = Some(what);
                        ui.close();
                    }
                }
            });
        });
        let chosen = self.tools.terrain.filter(|(id, _)| *id == set.id).map(|t| t.1);
        let mut rows: Vec<(Joining, String, usize)> =
            set.terrains.iter().enumerate().map(|(n, t)| (Joining::Terrain(n), t.name.clone(), t.joins.len())).collect();
        for (n, g) in set.grounds.iter().enumerate() {
            rows.push((Joining::Ground(n, 0), g.name.clone(), g.tiles.len()));
            rows.extend(g.kinds.iter().enumerate().map(|(k, kind)| (Joining::Ground(n, k as u8 + 1), kind.name.clone(), 0)));
        }
        for (what, name, count) in rows {
            if let Some((id, at, text, focus)) = &mut self.ui.terrain_rename
                && (*id, *at) == (set.id, what)
            {
                let resp = ui.add(egui::TextEdit::singleline(text).desired_width(150.0));
                if std::mem::take(focus) {
                    resp.request_focus();
                }
                if resp.lost_focus() {
                    let (.., text, _) = self.ui.terrain_rename.take().unwrap();
                    if !ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                        let doc = &mut self.docs[di].doc;
                        match what {
                            Joining::Terrain(n) => doc.rename_terrain(set.id, n, &text),
                            Joining::Ground(n, kind) => doc.rename_ground(set.id, n, (kind > 0).then_some(kind), &text),
                        };
                    }
                }
                continue;
            }
            let on = chosen == Some(what);
            let (row, tip) = match what {
                Joining::Ground(_, 0) => {
                    (ui.label(format!("{name}  ({count} tiles)")), "Right-click to add a kind, or to rename or delete it.")
                }
                Joining::Ground(n, kind) => {
                    let resp = ui.horizontal(|ui| {
                        ui.add_space(10.0);
                        let (rect, _) = ui.allocate_exact_size(vec2(14.0, 14.0), Sense::hover());
                        let [r, g, b] = set.grounds[n].kinds[kind as usize - 1].colour;
                        ui.painter().rect_filled(rect, 3.0, Color32::from_rgb(r, g, b));
                        ui.selectable_label(on, name.as_str())
                    });
                    (resp.inner, "Click to paint with it. Right-click to rename or delete it.")
                }
                Joining::Terrain(_) => (
                    ui.selectable_label(on, format!("{name}  ({count} tiles)")),
                    "Click to paint with it. Right-click to rename or delete it.",
                ),
            };
            if row.clicked() {
                self.tools.terrain = Some((set.id, what));
                self.tools.tool = Tool::Tiles;
                self.ui.tool_tab = ToolTab::Pixel;
                self.tools.tile_mode = crate::tools::TileMode::Terrain;
            }
            row.on_hover_text(tip).context_menu(|ui| {
                let many = |n: usize| set.grounds[n].kinds.len();
                if let Joining::Ground(n, 0) = what
                    && ui.add_enabled(many(n) < ground::MOST, egui::Button::new("Add Kind")).clicked()
                {
                    change = Some(TerrainChange::AddKind(n));
                    ui.close();
                }
                if ui.button("Rename…").clicked() {
                    self.ui.terrain_rename = Some((set.id, what, name.clone(), true));
                    ui.close();
                }
                let (text, tip, delete) = match what {
                    Joining::Terrain(n) => ("Delete Terrain", "Its tiles stay", TerrainChange::Delete(n)),
                    Joining::Ground(n, 0) => ("Delete Ground", "Its tiles stay", TerrainChange::DeleteGround(n)),
                    Joining::Ground(n, k) => {
                        ("Delete Kind", "Its tiles stay, but are no longer part of the ground", TerrainChange::DeleteKind(n, k))
                    }
                };
                if ui.button(text).on_hover_text(tip).clicked() {
                    change = Some(delete);
                    ui.close();
                }
            });
        }
        if let (Some(Joining::Ground(n, kind @ 1..)), Some(tile), Some(ground)) =
            (chosen, tile, chosen.and_then(|c| if let Joining::Ground(n, _) = c { set.grounds.get(n) } else { None }))
        {
            let lies = ground.tiles.get(&tile).copied();
            let counts = ground.used() | ground::places(lean);
            ui.horizontal(|ui| {
                let (rect, resp) = ui.allocate_exact_size(vec2(54.0, 54.0), Sense::click());
                let place =
                    |(x, y): (i32, i32)| Rect::from_min_size(rect.min + vec2((x + 1) as f32, (y + 1) as f32) * 18.0, vec2(17.0, 17.0));
                let no = ui.visuals().widgets.inactive.bg_fill;
                ui.painter().rect_filled(place((0, 0)), 2.0, if lies.is_some() { Color32::WHITE } else { no });
                let around = crate::grid::around(lean);
                let here = |bit: &usize| counts >> bit & 1 != 0;
                for bit in (0..8).filter(here) {
                    let of = lies.and_then(|l| ground.kinds.get((l[bit] as usize).wrapping_sub(1)));
                    let fill = of.map_or(no, |k| Color32::from_rgb(k.colour[0], k.colour[1], k.colour[2]));
                    ui.painter().rect_filled(place(around[bit]), 2.0, fill);
                }
                if resp.clicked()
                    && let Some(at) = resp.interact_pointer_pos()
                {
                    let all: Lies = std::array::from_fn(|bit| if here(&bit) { kind } else { 0 });
                    let new = match ((0..8).filter(here).find(|bit| place(around[*bit]).contains(at)), lies) {
                        (Some(bit), lies) => {
                            let mut new = lies.unwrap_or_default();
                            new[bit] = if new[bit] == kind { 0 } else { kind };
                            Some(new)
                        }
                        (None, Some(_)) => None,
                        (None, None) => Some(all),
                    };
                    change = Some(TerrainChange::Lies(n, new));
                }
                let text = match lies {
                    Some(_) => "What lies round the picked tile. Click a place to put the kind in hand there. The middle takes the tile out of the ground.",
                    None => "The picked tile is not in this ground. Click where the kind in hand lies, or the middle if it is all of that.",
                };
                ui.add(egui::Label::new(RichText::new(text).weak().small()).wrap());
            });
        }
        // What the picked tile joins in the terrain in hand.
        if let (Some(Joining::Terrain(n)), Some(tile)) = (chosen, tile)
            && n < set.terrains.len()
        {
            let joins = set.terrains[n].joins.get(&tile).copied();
            ui.horizontal(|ui| {
                let (rect, resp) = ui.allocate_exact_size(vec2(54.0, 54.0), Sense::click());
                let place =
                    |(x, y): (i32, i32)| Rect::from_min_size(rect.min + vec2((x + 1) as f32, (y + 1) as f32) * 18.0, vec2(17.0, 17.0));
                let (yes, no) = (ui.visuals().selection.bg_fill, ui.visuals().widgets.inactive.bg_fill);
                ui.painter().rect_filled(place((0, 0)), 2.0, if joins.is_some() { Color32::WHITE } else { no });
                let around = crate::grid::around(lean);
                // Hexagons have nothing to join at two of the places.
                let counts = |bit: usize| !hexagons || crate::grid::sides(lean) >> bit & 1 != 0;
                for (bit, side) in around.into_iter().enumerate().filter(|(bit, _)| counts(*bit)) {
                    let on = joins.is_some_and(|j| j >> bit & 1 != 0);
                    ui.painter().rect_filled(place(side), 2.0, if on { yes } else { no });
                }
                if resp.clicked()
                    && let Some(at) = resp.interact_pointer_pos()
                {
                    let bit = around.into_iter().enumerate().position(|(bit, side)| counts(bit) && place(side).contains(at));
                    change = Some(TerrainChange::Joins(
                        n,
                        match (bit, joins) {
                            (Some(bit), j) => Some(j.unwrap_or(0) ^ 1 << bit),
                            (None, Some(_)) => None,
                            (None, None) => Some(0),
                        },
                    ));
                }
                let text = match joins {
                    Some(_) if hexagons => "The sides where the picked tile joins on. The middle takes it out of the terrain.",
                    Some(_) => "The sides and corners where the picked tile joins on. The middle takes it out of the terrain.",
                    None => "The picked tile is not in this terrain. Click where it joins on to put it in.",
                };
                ui.add(egui::Label::new(RichText::new(text).weak().small()).wrap());
            });
        }
        change
    }

    fn change_terrain(&mut self, di: usize, set: &Arc<Tileset>, what: TerrainChange, tile: Option<usize>, hand: Option<&Block>) {
        let doc = &mut self.docs[di].doc;
        let ink = |c| crate::pixel::ink(&doc.state.space, c);
        let (fg, bg) = (ink(self.tools.fg), ink(self.tools.bg));
        let id = set.id;
        let made = match (what, tile) {
            (TerrainChange::Delete(n), _) => {
                doc.delete_terrain(id, n);
                self.tools.terrain = None;
                return;
            }
            (TerrainChange::DeleteGround(n), _) => {
                doc.delete_ground(id, n);
                self.tools.terrain = None;
                return;
            }
            (TerrainChange::DeleteKind(n, kind), _) => {
                doc.delete_kind(id, n, kind);
                self.tools.terrain = None;
                return;
            }
            (TerrainChange::AddKind(n), _) => {
                doc.add_kind(id, n);
                return;
            }
            (TerrainChange::Lies(n, lies), Some(tile)) => {
                doc.set_lies(id, n, tile, lies);
                return;
            }
            (TerrainChange::Mix(_) | TerrainChange::EmptyGround, _) => {
                let tiles: Vec<usize> = hand.iter().flat_map(|b| &b.cells).filter_map(|c| c.tile()).collect();
                let made = if let TerrainChange::Mix(edge) = what { doc.mix_ground(id, &tiles, edge) } else { doc.add_ground(id) };
                if let Some(n) = made {
                    self.take_joining(id, Joining::Ground(n, if what.lays() { 2 } else { 1 }), what.lays());
                }
                return;
            }
            (TerrainChange::Joins(n, joins), Some(tile)) => {
                doc.set_joins(id, n, tile, joins);
                return;
            }
            (TerrainChange::Starter, _) => {
                let tiles = terrain::starter(set.laid_on(), set.w, set.h, bg, fg);
                let count = set.tiles.len();
                doc.add_tiles(id, tiles);
                let made = terrain::pieces(set.laid_on().lean).len();
                let cells = (count..count + made).map(Cell::of).collect();
                self.tools.block = Block { tileset: id, w: made as i32, h: 1, cells, pushed: false };
                return;
            }
            (TerrainChange::Outlined, Some(tile)) if terrain::usable(&set.tiles[tile]) => terrain::Made::Outlined { tile, line: fg },
            (TerrainChange::Pieces, _) => {
                let tiles: Vec<usize> = hand.iter().flat_map(|b| &b.cells).filter_map(|c| c.tile()).collect();
                terrain::Made::Pieces(tiles)
            }
            (TerrainChange::Empty, _) => terrain::Made::Empty,
            _ => {
                self.notify("Pick a tile with something on it first");
                return;
            }
        };
        if let Some(n) = doc.add_terrain(id, made) {
            self.take_joining(id, Joining::Terrain(n), what.lays());
        }
    }

    /// Take up a terrain or ground that was just made.
    fn take_joining(&mut self, set: u64, what: Joining, ready: bool) {
        self.tools.terrain = Some((set, what));
        if ready {
            self.tools.tool = Tool::Tiles;
            self.ui.tool_tab = ToolTab::Pixel;
            self.tools.tile_mode = crate::tools::TileMode::Terrain;
            self.notify("Paint with it on the tilemap. Shift takes it away.");
        }
    }

    /// The tiles of a set to pick from. Dragging over several picks them as
    /// a block.
    fn tile_grid_ui(&mut self, ui: &mut egui::Ui, doc: DocId, set: &Arc<Tileset>, hand: Option<&Block>, uses: &[usize]) -> Option<Block> {
        if set.tiles.is_empty() {
            ui.weak(if self.tools.tile_editing.grow {
                "No tiles yet. Paint on the layer to make some, or add a blank one with +."
            } else {
                "No tiles yet. Add one with +."
            });
            return None;
        }
        let sheet = self.tile_sheet(doc, set)?;
        // Small tiles are shown larger, in whole steps.
        let zoom = (36 / set.w.max(set.h)).max(1) as f32;
        let fit = (64.0 / (set.w.max(set.h) as f32 * zoom)).min(1.0);
        let size = vec2(set.w as f32, set.h as f32) * zoom * fit;
        let step = size + vec2(2.0, 2.0);
        let columns = ((ui.available_width() - 14.0) / step.x).floor().max(1.0) as i32;
        let rows = (set.tiles.len() as i32 + columns - 1) / columns;
        let mut out = None;
        egui::ScrollArea::vertical().id_salt("specks-tile-grid").max_height(260.0).auto_shrink([false, true]).show(ui, |ui| {
            let (rect, response) = ui.allocate_exact_size(vec2(columns as f32 * step.x, rows as f32 * step.y), Sense::click_and_drag());
            let place = |c: i32, r: i32| Rect::from_min_size(rect.min + vec2(c as f32 * step.x + 1.0, r as f32 * step.y + 1.0), size);
            for (i, _) in set.tiles.iter().enumerate() {
                let at = place(i as i32 % columns, i as i32 / columns);
                if !ui.is_rect_visible(at) {
                    continue;
                }
                ui.painter().rect_filled(at, 0.0, Color32::from_gray(120));
                sheet.paint(
                    ui.painter(),
                    Cell::of(i),
                    [at.left_top(), at.right_top(), at.right_bottom(), at.left_bottom()],
                    Color32::WHITE,
                );
                if hand.is_some_and(|b| b.cells.iter().any(|c| c.tile() == Some(i))) {
                    ui.painter().rect_stroke(at, 0.0, Stroke::new(2.0, Color32::WHITE), egui::StrokeKind::Outside);
                    ui.painter().rect_stroke(at.shrink(1.0), 0.0, Stroke::new(1.0, Color32::BLACK), egui::StrokeKind::Inside);
                }
            }
            let cell_at = |p: Pos2| {
                let at = p - rect.min;
                (((at.x / step.x) as i32).clamp(0, columns - 1), ((at.y / step.y) as i32).clamp(0, rows - 1))
            };
            let start_id = response.id.with("start");
            if let Some(p) = response.interact_pointer_pos()
                && (response.is_pointer_button_down_on() || response.clicked())
            {
                let here = cell_at(p);
                if ui.input(|i| i.pointer.any_pressed()) {
                    ui.data_mut(|d| d.insert_temp(start_id, here));
                }
                let from = ui.data(|d| d.get_temp(start_id)).unwrap_or(here);
                let area = IRect::new(from.0.min(here.0), from.1.min(here.1), from.0.max(here.0) + 1, from.1.max(here.1) + 1);
                let tile = |c: i32, r: i32| {
                    let i = (r * columns + c) as usize;
                    if i < set.tiles.len() { Cell::of(i) } else { Cell::EMPTY }
                };
                let cells = (area.y0..area.y1).flat_map(|r| (area.x0..area.x1).map(move |c| (c, r))).map(|(c, r)| tile(c, r)).collect();
                let block = Block { tileset: set.id, w: area.width(), h: area.height(), cells, pushed: false };
                out = (!block.is_empty()).then_some(block);
            }
            if let Some(p) = response.hover_pos() {
                let (c, r) = cell_at(p);
                let i = (r * columns + c) as usize;
                if let Some(n) = uses.get(i) {
                    response.on_hover_text(format!(
                        "Tile {}, used {n} time{}. Drag to pick several.",
                        i + 1,
                        if *n == 1 { "" } else { "s" }
                    ));
                }
            }
        });
        out
    }

    // ------------------------------------------------------------ dialogs

    /// Ask for the size of tiles for a new layer, or to cut the active one
    /// up into.
    pub(super) fn ask_tile_size(&mut self, active_layer: bool) {
        let Some(d) = self.active_doc() else { return };
        if active_layer && (d.active_layer().map.is_some() || !d.active_layer().has_paint()) {
            self.notify("Pick a layer of paint to make a tilemap of");
            return;
        }
        let form = self.ui.tile_form;
        let what = if active_layer { TilesFor::ActiveLayer } else { TilesFor::NewLayer };
        self.dialogs.tile_size = Some(TileSizeDialog { doc: d.id, form, what });
    }

    /// Take a picture from a file as a sheet of tiles.
    pub(super) fn import_tiles(&mut self, doc: DocId, path: &std::path::Path) {
        let Some(di) = self.doc_index(doc) else { return };
        match crate::io::load(path, 0) {
            Ok(from) => {
                let flat = crate::composite::flatten_to_layer(from.source());
                let picture = match from.state.space.converter_to(&self.docs[di].doc.state.space) {
                    Some(convert) => convert.layer(&flat),
                    None => flat,
                };
                let name = path.file_stem().and_then(|n| n.to_str()).unwrap_or("").to_owned();
                let form = self.ui.tile_form;
                self.dialogs.tile_size = Some(TileSizeDialog { doc, form, what: TilesFor::Picture { name, picture } });
            }
            Err(e) => self.dialogs.error = Some(format!("Could not open {}:\n{e}", path.display())),
        }
    }

    pub(super) fn tile_size_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut t) = self.dialogs.tile_size.take() else { return };
        let Some(di) = self.doc_index(t.doc) else { return };
        let mut result = None;
        egui::Modal::new(egui::Id::unique("specks-tile-size")).show(ctx, |ui| {
            ui.set_width(290.0);
            let (title, ok) = match t.what {
                TilesFor::NewLayer => ("New Tilemap Layer", "Create"),
                TilesFor::ActiveLayer => ("Make Tilemap of Layer", "Make"),
                TilesFor::Picture { .. } => ("Import Tileset", "Import"),
            };
            ui.heading(title);
            let size = match &t.what {
                TilesFor::Picture { picture, .. } => (picture.width(), picture.height()),
                _ => (self.docs[di].doc.width(), self.docs[di].doc.height()),
            };
            t.form.ui(ui);
            ui.add_space(4.0);
            let [w, h] = t.form.size();
            let text = match t.what {
                TilesFor::Picture { .. } => format!("{} × {} px gives {} × {} tiles of {w} × {h}.", size.0, size.1, size.0 / w, size.1 / h),
                _ => {
                    let map = Laid::over(t.form.grid(), size.0, size.1, [0, 0], false);
                    format!("{} × {} px takes {} × {} cells.", size.0, size.1, map.cols, map.rows)
                }
            };
            ui.label(RichText::new(text).weak());
            result = dialogs::confirm_row(ui, ok);
        });
        match result {
            Some(true) => {
                self.ui.tile_form = t.form;
                let ([w, h], grid) = (t.form.size(), Some(t.form.grid()));
                let d = &mut self.docs[di].doc;
                match t.what {
                    TilesFor::NewLayer => {
                        d.add_tilemap(Err(Tileset::empty(w, h, grid)));
                    }
                    TilesFor::ActiveLayer if d.locked() => self.notify(super::LOCKED),
                    TilesFor::ActiveLayer => {
                        d.tiles_from_layer(w, h, grid);
                    }
                    TilesFor::Picture { name, picture } => {
                        let tiles = Tileset::from_sheet(name, &picture, w, h);
                        let set = Tileset { grid: Tileset::empty(w, h, grid).grid, ..tiles };
                        if set.tiles.is_empty() {
                            self.notify("There are no tiles of that size in the picture");
                            return;
                        }
                        let count = set.tiles.len();
                        self.ui.tileset = Some(d.import_tileset(set));
                        self.notify(format!("Imported {count} tiles"));
                    }
                }
                self.ui.right_tab = super::RightTab::Tiles;
            }
            Some(false) => {}
            None => self.dialogs.tile_size = Some(t),
        }
    }
}
