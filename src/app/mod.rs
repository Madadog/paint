//! The application: open documents, their views, the tools, and the frame loop.

mod brushes;
mod canvas;
pub mod colors;
mod colouring;
mod comic;
mod copy;
mod crop;
mod curves;
mod dialogs;
mod effects;
mod filters;
mod find;
mod harmony;
mod histogram;
mod indexed;
mod interface;
mod keep;
mod lasso;
mod likeness;
mod mend;
mod overview;
mod pad;
mod panels;
mod pixel;
mod proofing;
mod range;
mod reduce;
mod reference;
mod reshape;
mod rulers;
mod saving;
mod sound;
mod steps;
mod taps;
mod text;
mod tiles;
mod timelapse;
mod timeline;
mod vector;
mod wheel;
pub use panels::RightTab;
mod trace;
mod transform;
pub use transform::turn_layers;

use crate::brush::own::Picture;
use crate::brush::sets::{self, Library};
use crate::brush::tips::Tip;
use crate::brush::{EngineKind, OwnTip};
use crate::color::{ColorState, Rgba};
use crate::colorspace::ColorSpace;
use crate::document::{Clip, DocId, Document};
use crate::filename;
use crate::filters::{Effect, EffectKind};
use crate::gradient::{Fade, Stops};
use crate::io::{self, extension as ending_of};
use crate::keymap::{Action, Keymap, Shortcut};
use crate::palette::Palette;
use crate::projection::{Projection, Quad};
use crate::ramps;
use crate::resample::Turn;
use crate::seen::Seen;
use crate::settings::{self, Settings};
use crate::swatches;
use crate::tablet::{BackendChoice, PenSample, Tablet};
use crate::tiles::IRect;
use crate::tones::GradientMap;
use crate::tools::ToolState;
use crate::view::{View, ViewId};
use canvas::{Drag, Preview};
use eframe::egui::{self, Key, Rect, Vec2, pos2, vec2};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

/// Start-up settings from the command line.
pub struct Options {
    pub tablet: BackendChoice,
    /// Ask for file names in a plain in-app box instead of the system dialog.
    pub simple_dialogs: bool,
    /// The settings file, or `None` to neither read nor write one.
    pub settings: Option<PathBuf>,
    /// What that file held at start-up.
    pub saved: Settings,
    pub files: Vec<PathBuf>,
}

/// An open document and its display cache.
pub struct DocEntry {
    pub doc: Document,
    pub proj: Projection,
    /// The same for the overview, while that shows it.
    small: Option<Projection>,
    /// What has changed since its time-lapse last had a picture, and when
    /// that was.
    unfilmed: IRect,
    filmed_at: f64,
}

impl DocEntry {
    fn new(doc: Document) -> Self {
        let proj = Projection::new(format!("doc{}", doc.id), doc.width(), doc.height());
        Self { unfilmed: doc.bounds(), filmed_at: f64::NEG_INFINITY, doc, proj, small: None }
    }

    /// Pass document changes on to the display cache. True if there were any.
    pub fn sync(&mut self) -> bool {
        let d = self.doc.take_damage();
        if d.resized {
            self.proj.resize(self.doc.width(), self.doc.height());
            self.small = None;
            self.unfilmed = self.doc.bounds();
            return true;
        }
        if d.rect.is_empty() {
            return false;
        }
        self.proj.invalidate(d.rect);
        if let Some(small) = &mut self.small {
            small.invalidate(d.rect);
        }
        self.unfilmed.add(d.rect);
        true
    }
}

/// Things the interface can ask for. Menus, buttons and shortcuts queue
/// these; they run once per frame, after the interface has been drawn.
#[derive(Clone, Debug, PartialEq)]
pub enum Cmd {
    NewDialog,
    Open,
    OpenPaths(Vec<PathBuf>),
    /// Open pictures to look at while painting.
    References(Vec<PathBuf>),
    Save,
    SaveAs,
    CloseView(ViewId),
    CloseActive,
    CloseAll,
    Quit,
    Undo,
    Redo,
    /// Undo or redo until this many steps can be undone.
    HistoryGoto(usize),
    NewView,
    Tile,
    Cascade,
    ToggleMaximize,
    Activate(ViewId),
    ZoomIn,
    ZoomOut,
    ZoomActual,
    ZoomFit,
    RotateView(f32),
    ResetRotation,
    MirrorView,
    LayerAdd,
    LayerDuplicate,
    LayerDelete,
    LayerMergeDown,
    LayerMove(i32),
    LayerGroup,
    LayerUngroup,
    /// A new layer for shapes.
    LayerAddVector,
    /// A new layer that changes the colours of what is below it.
    LayerAdjust(EffectKind),
    ReferenceOpen,
    /// Have the active layer show only on the one below it, or not any more.
    LayerClip,
    /// Flip or turn what is selected, or the layers picked.
    LayerTurn(Turn),
    /// Make plain paint of the active layer's shapes.
    LayerRasterise,
    /// Give the active layer a mask, or take it away for good.
    MaskAdd,
    MaskDelete,
    /// Work the mask into the layer's paint.
    MaskApply,
    /// Switch the mask off or on.
    MaskToggle,
    /// Select what the mask lets show.
    MaskSelect,
    /// Send edits to the mask (or back to the layer's paint).
    MaskEdit(bool),
    LayerClear,
    /// Have wet paint dry at once.
    Dry,
    LayerFill,
    Mend,
    /// Do recorded steps.
    PlaySteps(usize),
    Flatten,
    FlipH,
    FlipV,
    Rotate90(bool),
    Trim,
    Crop,
    CanvasSizeDialog,
    ScaleImageDialog,
    ColorSpaceDialog,
    /// Files of the image keep 16 bits per channel, or 8.
    SetDeep(bool),
    SelectAll,
    Deselect,
    InvertSelection,
    SelectLayer,
    /// Paint the selection, or be done with that.
    PaintSelection,
    /// Ask for colours to select.
    ColoursDialog,
    /// Ask by how much to grow, shrink, feather or border the selection.
    ReshapeDialog(reshape::ReshapeKind),
    /// Set up an adjustment or filter (or just do it, if it has nothing to set).
    EffectDialog(EffectKind),
    RepeatEffect,
    Cut,
    Copy,
    CopyMerged,
    /// Paste what Specks copied, or failing that ask the system clipboard.
    Paste,
    /// The system delivered a paste (Ctrl+V, or the answer to that request).
    Pasted,
    SwapColors,
    DefaultColors,
    CancelDrag,
    /// Turn to other frames, or change them.
    Frames(timeline::FrameCmd),
    /// Ask for a file to write something for other programs to.
    Export(dialogs::ExportKind),
    /// Ask for a picture of tiles, or for pictures to add as frames.
    ImportTiles,
    ImportFrames,
    ImportSound,
    /// Ask for a picture to be the brush's paper.
    BrushPaper,
    /// Ask for a picture to fill the picked shapes with.
    PatternFile,
    /// Of one of the pictures there are, for the active adjustment.
    TakeColours(usize),
    /// Ask for files of brushes to add.
    ImportBrushes,
    ReadBrushes(Vec<PathBuf>),
    /// Ask where to save a set of brushes.
    ExportBrushes(usize),
    /// Make a brush tip of a file, or else of what is selected.
    BrushTip {
        file: bool,
    },
    /// A tilemap layer, new or made of the active one.
    TilemapDialog(bool),
    /// A line round what is on the layer, or just inside it.
    Outline(bool),
    TakeStamp,
    PaletteFromImage,
    Palette {
        export: bool,
    },
    /// Ask for the colours to bring the image to, and perhaps to keep it to.
    /// Make shapes of the layer's pixels, or of the selection.
    TraceDialog,
    SelectToShape,
    SelectStroke,
    ReduceDialog {
        keep: bool,
    },
}

enum FileResult {
    Open(Vec<PathBuf>),
    SaveAs(DocId, PathBuf),
    /// An ICC profile picked for the colour space dialog.
    Profile(PathBuf),
    ImportPalette(PathBuf),
    ImportGradients(Vec<PathBuf>),
    ExportGradients(PathBuf),
    StepFiles(Vec<PathBuf>),
    StepFolder(PathBuf),
    Steps(Vec<PathBuf>),
    ExportSteps(usize, PathBuf),
    BrushTip(PathBuf),
    BrushPaper(PathBuf),
    Pattern(PathBuf),
    Likeness(PathBuf),
    Brushes(Vec<PathBuf>),
    ExportBrushes(usize, PathBuf),
    ExportPalette(PathBuf),
    Export(DocId, dialogs::ExportKind, PathBuf),
    Tiles(DocId, PathBuf),
    Frames(DocId, Vec<PathBuf>),
    Sounds(DocId, Vec<PathBuf>),
    References(Vec<PathBuf>),
    Cancelled,
}

/// Documents waiting for a save / discard decision before they close.
struct PendingClose {
    queue: Vec<DocId>,
    /// Quit the application once the queue is empty.
    quit: bool,
}

/// Interface state that is not part of any document.
struct UiState {
    library: Library,
    /// The set the brush in hand was picked from.
    brush_set: String,
    /// What is typed to find a brush.
    brush_filter: String,
    /// A set that is to be shown open, as it has just been added.
    open_set: Option<String>,
    /// The set being renamed, with the text so far, and the one that may be
    /// about to be removed.
    set_rename: Option<(String, String, bool)>,
    /// Where the pop-up at the pen is, if it is open.
    wheel: Option<egui::Pos2>,
    wheel_asked: bool,
    /// Brushes that always are in it, and those used last.
    ring_brushes: Vec<String>,
    used_brushes: Vec<String>,
    set_remove: Option<String>,
    thumbs: HashMap<String, egui::TextureHandle>,
    /// Sample strokes that were not there when the list was last drawn.
    thumbs_wanted: Vec<(usize, usize)>,
    /// The brush whose preview texture is current.
    preview: Option<(crate::brush::Brush, Rgba, egui::TextureHandle)>,
    /// The colours as the picker holds them: hue survives a trip through
    /// grey or black, which RGB alone would forget.
    fg: ColorState,
    bg: ColorState,
    picker: colors::Picker,
    /// The colour picker edits the background colour.
    edit_bg: bool,
    hex: String,
    /// Layer being renamed: its id and the text so far.
    rename: Option<(u64, String, bool)>,
    /// The picked layers are being dragged to another place in the list.
    layer_drag: bool,
    /// The user's own palettes, the one in use (0 is the built-in one,
    /// then these counting from 1), and the swatch last clicked in it.
    palettes: Vec<Palette>,
    palette: usize,
    palette_pick: Option<usize>,
    /// The swatch picked in an image's own palette follows the foreground
    /// colour, which was this when it was last looked at.
    recolouring: Option<Rgba>,
    /// The saved gradients, and the one the gradient tool uses when it is
    /// set to use one.
    gradients: Vec<Stops>,
    gradient: usize,
    /// The new name being typed for the palette in use.
    palette_rename: Option<(String, bool)>,
    /// What is typed to find a font in the text tool's list.
    font_filter: String,
    /// Height of the layer list, as last laid out.
    layers_height: f32,
    /// New image windows open filling the work area, as the one in front does.
    maximize_images: bool,
    /// What the upper part of the right-hand panel shows.
    right_tab: panels::RightTab,
    /// The tab of the toolbox that is showing.
    tool_tab: crate::tools::ToolTab,
    /// The image and revision the history list last scrolled to.
    history_seen: (DocId, u64),
    show_panels: bool,
    pixel_grid: bool,
    /// How images are shown: not kept, as it would puzzle next time.
    seen: Seen,
    tile_grid: bool,
    /// Rulers are shown, and tools keep to them.
    rulers: bool,
    rulers_hold: bool,
    /// What is moved lines up with the canvas and what else is on it.
    line_up: bool,
    /// The timeline is wanted, where there is a use for it.
    timeline: bool,
    timeline_height: f32,
    /// The other end of a stretch of frames picked in the timeline.
    frame_anchor: Option<(DocId, usize)>,
    /// The image and frame the timeline last scrolled to.
    frame_seen: (DocId, usize),
    play_loop: bool,
    /// Play only the tag that the current frame is in.
    play_tag: bool,
    /// Play the sounds too.
    play_sound: bool,
    /// A sound being dragged along the timeline: its place, the frame it was
    /// taken hold of in and the one it began with.
    sound_held: Option<(usize, usize, usize)>,
    onion: settings::Onion,
    /// The set the Tiles panel shows when the active layer has none, the
    /// new name being typed for one, and the last size asked for.
    tileset: Option<u64>,
    tileset_rename: Option<(u64, String, bool)>,
    /// The same for a terrain, a ground or a kind of one, and its set. The
    /// ground itself is kind 0.
    terrain_rename: Option<(u64, crate::tools::Joining, String, bool)>,
    tile_form: tiles::TileForm,
    /// How many shades to make a ramp of.
    ramp_steps: usize,
    /// New images keep 16 bits per channel in their files.
    deep_new: bool,
    /// How many of their pixels go to an inch, and what sizes are told in.
    ppi_new: f32,
    unit: crate::paper::Unit,
    /// The space the colour pickers' numbers are in: the active image's.
    picker_space: ColorSpace,
}

pub struct App {
    docs: Vec<DocEntry>,
    views: Vec<View>,
    active: Option<ViewId>,
    next_id: u64,
    /// What new images are called: see `filename.rs`.
    name_pattern: String,
    tools: ToolState,
    tablet: Tablet,
    drag: Drag,
    /// Each adjustment and filter as it was last set, and the last one used.
    effects: HashMap<EffectKind, Effect>,
    last_effect: Option<Effect>,
    /// Pixels the transform tool has taken up and not yet put down.
    transform: Option<Box<transform::Session>>,
    /// The colours the screen shows, and how that was chosen.
    screen: ColorSpace,
    screen_choice: settings::ScreenSettings,
    /// What the system says the screen shows.
    system_screen: proofing::SystemScreen,
    /// What images are shown as, if not as they are, and the choice of it.
    proof: Option<crate::proof::Proof>,
    proof_choice: crate::proof::ProofSettings,
    /// How the last image was saved for print.
    print_choice: crate::print::PrintSettings,
    /// How a copy was last exported, and the one that is being written.
    copy_choice: crate::copy::CopySettings,
    copy_bytes: Arc<Vec<u8>>,
    references: Vec<reference::Reference>,
    writer: saving::Writer,
    recorder: crate::timelapse::Recorder,
    lining: std::cell::RefCell<rulers::Lining>,
    /// Record how new images are painted, and how large.
    record_new: bool,
    film_side: i32,
    copies: saving::Copies,
    /// An animation that is playing.
    playing: Option<timeline::Playing>,
    /// The sound card, while it is in use, and when it last was.
    player: Option<(crate::sound::Player, f64)>,
    /// There was none when it was last asked for.
    no_sound: bool,
    /// Neighbouring frames that show through, and sets of tiles, as textures.
    skins: Vec<timeline::OnionSkin>,
    tile_sheets: Vec<tiles::TileSheet>,
    /// A text being written with the text tool.
    text: Option<Box<text::Session>>,
    /// Letters copied from a text, with their looks.
    text_clip: Option<crate::text::Words>,
    /// The shape the vector tools have picked, and the path the pen is
    /// in the middle of drawing.
    picked: Option<vector::Picked>,
    /// The shapes picked along with it.
    company: vector::Company,
    /// Paths that are being given fewer nodes.
    simpler: Option<vector::Simpler>,
    pen: Option<vector::PenPath>,
    /// The lasso that is being laid point by point.
    lasso: Option<lasso::LassoPath>,
    /// When and where the pointer last went down on a canvas, to tell a
    /// double click.
    last_press: Option<(f64, egui::Pos2)>,
    /// Where that tool's frame would start out in each image, and the
    /// revision and layer that was worked out for.
    transform_frames: HashMap<DocId, (transform::FrameKey, Option<IRect>)>,
    /// Pen samples not yet consumed by a stroke.
    pen_backlog: Vec<PenSample>,
    /// Where the last stroke ended, for Shift+click lines.
    last_stroke_end: Option<(DocId, Vec2)>,
    /// The line a Shift+click would draw, shown while Shift is held.
    hover: Option<Preview>,
    /// Frame on which a canvas last asked for that line.
    hover_frame: u64,
    /// Random seed of the next Shift+click line, so that the click draws
    /// what was shown.
    hover_seed: u64,
    /// How long the last shape preview took to paint, in seconds.
    preview_cost: f64,
    /// The same for the last gradient.
    gradient_cost: f64,
    /// Pixels cut or copied, for pasting into any open image.
    clipboard: Option<Clip>,
    /// Shapes copied here, if they were copied last.
    copied_shapes: Option<vector::CopiedShapes>,
    /// A sample of those pixels as they were offered to other programs, to
    /// recognise them when the system hands them back.
    clipboard_print: Vec<egui::Color32>,
    /// An image the system clipboard delivered, waiting to be pasted.
    pasted: Option<std::sync::Arc<egui::ColorImage>>,
    /// The same of text, which may be a drawing.
    pasted_text: Option<String>,
    /// Ignore the pointer until every button is up (after a touch gesture).
    suppress_pointer: bool,
    /// Fingers that tap to undo and redo.
    taps: taps::Taps,
    /// Frame on which canvas input was last handled.
    input_frame: u64,
    /// A menu or drop-down was open last frame; it owns single-key presses.
    popup_open: bool,
    cmds: Vec<Cmd>,
    keymap: Keymap,
    settings_path: Option<PathBuf>,
    /// The settings as last written to the file.
    saved: Settings,
    saved_at: f64,
    /// Most recent first.
    recent_files: Vec<PathBuf>,
    /// Steps that were recorded, and those being recorded now.
    routines: Vec<crate::routine::Routine>,
    /// How it looks, and that as it was last put into effect.
    interface: settings::InterfaceSettings,
    interface_shown: Option<settings::InterfaceSettings>,
    recording: Option<steps::Recorder>,
    /// The rulers tool.
    ruler: rulers::RulerTool,
    crop: crop::CropTool,
    frame: u64,
    seed: u64,
    checker: Option<egui::TextureHandle>,
    ants: Option<egui::TextureHandle>,
    quads: Vec<Quad>,
    /// The area the document windows live in.
    mdi_rect: Rect,
    ui: UiState,
    dialogs: dialogs::Dialogs,
    pending_close: Option<PendingClose>,
    allow_quit: bool,
    file_tx: Sender<FileResult>,
    file_rx: Receiver<FileResult>,
    brushes_tx: Sender<brushes::Read>,
    brushes_rx: Receiver<brushes::Read>,
    native_dialog_open: bool,
    simple_dialogs: bool,
    /// The main window's size, place and state, as last seen.
    window: settings::WindowSettings,
    /// The window was not maximised on the frame before this one either.
    window_settled: bool,
    /// A transient message for the status bar and when it expires.
    notice: Option<(String, f64)>,
    now: f64,
    /// How many pixels of the screen go to a point.
    fine: f32,
    last_title: String,
}

/// A scattering of an image's pixels, enough to tell whether another image
/// of the same size is the same picture.
fn fingerprint(image: &egui::ColorImage) -> Vec<egui::Color32> {
    const N: usize = 16;
    let [w, h] = image.resolution();
    if w == 0 || h == 0 {
        return Vec::new();
    }
    (0..N * N).map(|i| image.pixels()[((i / N) * 2 + 1) * h / (2 * N) * w + ((i % N) * 2 + 1) * w / (2 * N)]).collect()
}

/// Said when something would change a layer that is locked.
const LOCKED: &str = "The layer is locked. Unlock it with the padlock in its row, or pick another.";

/// True if two fingerprints agree, give or take the rounding that a trip
/// through the clipboard's straight-alpha format causes.
fn prints_match(a: &[egui::Color32], b: &[egui::Color32]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(p, q)| p.to_array().iter().zip(q.to_array()).all(|(x, y)| x.abs_diff(y) <= 8))
}

/// Where the built-in path box starts out: the folder Specks was run from.
/// A path with an ending, which is one's own if there is one.
fn with_ending(mut path: PathBuf, ending: &str) -> PathBuf {
    if path.extension().is_none() {
        path.set_extension(ending);
    }
    path
}

fn start_folder() -> PathBuf {
    std::env::current_dir().unwrap_or_default()
}

/// Make a brush tip of part of an image as it looks, with its size there.
fn tip_of(d: &Document, name: &str, area: crate::tiles::IRect) -> Result<(OwnTip, f32), String> {
    OwnTip::from_picture(name, Picture::part_of(d, area))
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, options: Options) -> Self {
        let tablet = Tablet::new(cc, options.tablet);
        let (file_tx, file_rx) = channel();
        let (brushes_tx, brushes_rx) = channel();
        let tools = ToolState::default();
        // The size is among the settings, and not only the keys'.
        cc.egui_ctx.options_mut(|o| o.zoom_with_keyboard = false);
        cc.egui_ctx.all_styles_mut(|style| {
            style.spacing.item_spacing = vec2(6.0, 5.0);
            style.interaction.tooltip_delay = 0.6;
        });
        let mut app = Self {
            docs: Vec::new(),
            views: Vec::new(),
            active: None,
            next_id: 1,
            name_pattern: filename::DEFAULT.to_owned(),
            ui: UiState {
                library: Library::new(),
                brush_set: String::new(),
                brush_filter: String::new(),
                open_set: None,
                set_rename: None,
                wheel: None,
                wheel_asked: false,
                ring_brushes: Vec::new(),
                used_brushes: Vec::new(),
                set_remove: None,
                thumbs: HashMap::new(),
                thumbs_wanted: Vec::new(),
                preview: None,
                fg: ColorState::new(tools.fg),
                bg: ColorState::new(tools.bg),
                picker: colors::Picker::default(),
                edit_bg: false,
                hex: tools.fg.hex(),
                rename: None,
                layer_drag: false,
                palettes: Vec::new(),
                palette: 0,
                palette_pick: None,
                recolouring: None,
                gradients: Stops::builtin(),
                gradient: 0,
                palette_rename: None,
                font_filter: String::new(),
                layers_height: 300.0,
                maximize_images: false,
                right_tab: panels::RightTab::Brushes,
                tool_tab: crate::tools::ToolTab::Paint,
                history_seen: (0, 0),
                show_panels: true,
                pixel_grid: true,
                seen: Seen::Plain,
                tile_grid: true,
                rulers: true,
                rulers_hold: true,
                line_up: true,
                timeline: true,
                timeline_height: 170.0,
                frame_anchor: None,
                frame_seen: (0, 0),
                play_loop: true,
                play_tag: true,
                play_sound: true,
                sound_held: None,
                onion: settings::Onion::default(),
                tileset: None,
                tileset_rename: None,
                terrain_rename: None,
                tile_form: tiles::TileForm::default(),
                ramp_steps: 5,
                deep_new: false,
                ppi_new: crate::paper::USUAL,
                unit: Default::default(),
                picker_space: ColorSpace::srgb(),
            },
            tools,
            tablet,
            drag: Drag::None,
            effects: HashMap::new(),
            last_effect: None,
            transform: None,
            screen: ColorSpace::srgb(),
            screen_choice: settings::ScreenSettings::default(),
            system_screen: proofing::SystemScreen::default(),
            proof: None,
            proof_choice: Default::default(),
            print_choice: Default::default(),
            copy_choice: Default::default(),
            copy_bytes: Default::default(),
            references: Vec::new(),
            writer: saving::Writer::new(cc.egui_ctx.clone()),
            recorder: crate::timelapse::Recorder::new(cc.egui_ctx.clone()),
            lining: Default::default(),
            record_new: false,
            film_side: 1280,
            copies: saving::Copies::default(),
            playing: None,
            player: None,
            no_sound: false,
            skins: Vec::new(),
            tile_sheets: Vec::new(),
            text: None,
            text_clip: None,
            picked: None,
            company: Default::default(),
            simpler: None,
            pen: None,
            lasso: None,
            last_press: None,
            transform_frames: HashMap::new(),
            pen_backlog: Vec::new(),
            last_stroke_end: None,
            hover: None,
            hover_frame: 0,
            hover_seed: 0x2545_F491_4F6C_DD1D,
            preview_cost: 0.0,
            gradient_cost: 0.0,
            clipboard: None,
            copied_shapes: None,
            clipboard_print: Vec::new(),
            pasted: None,
            pasted_text: None,
            suppress_pointer: false,
            taps: taps::Taps::default(),
            input_frame: 0,
            popup_open: false,
            cmds: Vec::new(),
            keymap: Keymap::default(),
            settings_path: options.settings,
            saved: Settings::default(),
            saved_at: 0.0,
            recent_files: Vec::new(),
            routines: Vec::new(),
            interface: Default::default(),
            interface_shown: None,
            recording: None,
            frame: 0,
            ruler: rulers::RulerTool::default(),
            crop: crop::CropTool::default(),
            seed: 0x9E37_79B9_7F4A_7C15,
            checker: None,
            ants: None,
            quads: Vec::new(),
            mdi_rect: Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0)),
            dialogs: dialogs::Dialogs::default(),
            pending_close: None,
            allow_quit: false,
            file_tx,
            file_rx,
            brushes_tx,
            brushes_rx,
            native_dialog_open: false,
            simple_dialogs: options.simple_dialogs,
            window: settings::WindowSettings::default(),
            window_settled: false,
            notice: None,
            now: 0.0,
            fine: 1.0,
            last_title: String::new(),
        };
        if app.settings_path.is_some() {
            app.apply_settings(&options.saved);
            // What was read is not necessarily what would be written (a
            // damaged part, a brush out of range): compare with the latter.
            app.open_references(&cc.egui_ctx, options.saved.view.references.clone(), true);
            app.saved = app.settings();
        }
        if options.files.is_empty() {
            app.new_document(1600, 1000, Some(Rgba::WHITE));
        } else {
            app.open_paths(&options.files);
            if app.docs.is_empty() {
                app.new_document(1600, 1000, Some(Rgba::WHITE));
            }
        }
        app.start_recovery();
        app.watch_screen(&cc.egui_ctx, cc);
        app
    }

    // ----- lookups -------------------------------------------------------

    fn fresh_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn next_seed(&mut self) -> u64 {
        self.seed = self.seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        self.seed
    }

    fn doc_index(&self, id: DocId) -> Option<usize> {
        self.docs.iter().position(|e| e.doc.id == id)
    }

    fn view_index(&self, id: ViewId) -> Option<usize> {
        self.views.iter().position(|v| v.id == id)
    }

    fn active_view_index(&self) -> Option<usize> {
        self.active.and_then(|id| self.view_index(id))
    }

    fn active_doc_index(&self) -> Option<usize> {
        self.active_view_index().and_then(|vi| self.doc_index(self.views[vi].doc))
    }

    fn active_doc(&self) -> Option<&Document> {
        self.active_doc_index().map(|i| &self.docs[i].doc)
    }

    fn active_doc_mut(&mut self) -> Option<&mut Document> {
        self.active_doc_index().map(|i| &mut self.docs[i].doc)
    }

    fn notify(&mut self, text: impl Into<String>) {
        self.notice = Some((text.into(), self.now + 5.0));
    }

    /// A tool colour in the numbers the pickers show: those of the active
    /// image's space, and the nearest it has if it has not got the colour.
    fn picked(&self, c: Rgba) -> Rgba {
        self.ui.picker_space.color_from_srgb(c)
    }

    /// A tool colour as the screen is to be sent it.
    fn on_screen(&self, c: Rgba) -> egui::Color32 {
        let [r, g, b] = self.screen.color_from_srgb(c).to_rgb8();
        egui::Color32::from_rgb(r, g, b)
    }

    /// How the pickers' colours get onto the screen.
    fn look(&self) -> colors::Look {
        colors::Look { space: self.ui.picker_space.clone(), screen: self.screen.clone() }
    }

    fn set_fg(&mut self, c: Rgba) {
        self.tools.fg = c;
        let own = self.picked(c);
        self.ui.fg.set_rgb(own);
        if !self.ui.edit_bg {
            self.ui.hex = own.hex();
        }
    }

    fn set_bg(&mut self, c: Rgba) {
        self.tools.bg = c;
        let own = self.picked(c);
        self.ui.bg.set_rgb(own);
        if self.ui.edit_bg {
            self.ui.hex = own.hex();
        }
    }

    /// The pickers work in the space of the image in front: when that is
    /// another one, they take up the colours again in its numbers.
    fn follow_picker_space(&mut self) {
        let space = self.active_doc().map_or_else(ColorSpace::srgb, |d| d.state.space.for_picking());
        if space != self.ui.picker_space {
            self.ui.picker_space = space;
            let (fg, bg) = (self.picked(self.tools.fg), self.picked(self.tools.bg));
            self.ui.fg = ColorState::new(fg);
            self.ui.bg = ColorState::new(bg);
            self.ui.hex = if self.ui.edit_bg { bg.hex() } else { fg.hex() };
        }
    }

    // ----- settings ------------------------------------------------------

    /// Everything that is kept between sessions, as it stands now.
    fn settings(&self) -> Settings {
        Settings {
            keys: self.keymap.to_settings(),
            brush: Some(self.tools.brush.clone()),
            eraser: Some(self.tools.eraser.clone()),
            brushes: Vec::new(),
            colors: settings::Colors {
                foreground: self.tools.fg.hex(),
                background: self.tools.bg.hex(),
                recent: self.tools.recent.iter().map(|c| c.hex()).collect(),
                selector: self.ui.picker.selector,
                sliders: self.ui.picker.model,
                palettes: self
                    .ui
                    .palettes
                    .iter()
                    .map(|p| settings::SavedPalette { name: p.name.clone(), colors: p.colors.iter().map(|c| c.hex()).collect() })
                    .collect(),
                palette: self.ui.palette.checked_sub(1).and_then(|i| self.ui.palettes.get(i)).map_or(String::new(), |p| p.name.clone()),
                gradients: self.ui.gradients.iter().map(settings::SavedGradient::of).collect(),
                gradient: self.ui.gradients.get(self.ui.gradient).map_or(String::new(), |g| g.name.clone()),
            },
            tools: settings::Tools {
                fill: self.tools.fill,
                gradient: self.tools.gradient,
                select: self.tools.select,
                transform: self.tools.transform,
                text: self.tools.text.clone(),
                shapes: self.tools.vector,
                tab: self.ui.tool_tab,
                pick_from_all_layers: self.tools.pick_merged,
                shapes_from_centre: self.tools.shape_from_center,
                colouring: self.dialogs.colouring.how,
                scale_filter: self.tools.scale_filter,
                pixel: self.tools.pixel.clone(),
                tile_mode: self.tools.tile_mode,
                tile_editing: self.tools.tile_editing,
            },
            ring_brushes: self.ui.ring_brushes.clone(),
            used_brushes: self.ui.used_brushes.clone(),
            tablet: settings::TabletSettings { curve: self.tablet.curve, buttons: self.tablet.buttons, taps: self.taps.on },
            interface: self.interface.clone(),
            view: settings::ViewSettings {
                pixel_grid: self.ui.pixel_grid,
                tile_grid: self.ui.tile_grid,
                rulers: self.ui.rulers,
                rulers_hold: self.ui.rulers_hold,
                line_up: self.ui.line_up,
                screen: self.screen_choice.clone(),
                proof: self.proof_choice.clone(),
                print: self.print_choice.clone(),
                copy: self.copy_choice.clone(),
                onion: self.ui.onion,
                references: self.reference_files(),
            },
            files: settings::FileSettings {
                sixteen_bits: self.ui.deep_new,
                ppi: self.ui.ppi_new,
                unit: self.ui.unit,
                name_pattern: self.name_pattern.clone(),
                recovery_minutes: self.copies.every,
                record_new: self.record_new,
                film_side: self.film_side,
            },
            window: settings::WindowSettings {
                panels: self.ui.show_panels,
                right_tab: self.ui.right_tab,
                layers_height: self.ui.layers_height.round(),
                maximize_images: self.ui.maximize_images,
                timeline: self.ui.timeline,
                timeline_height: self.ui.timeline_height.round(),
                ..self.window.clone()
            },
            recent_files: self.recent_files.clone(),
            steps: self.routines.clone(),
        }
    }

    fn apply_settings(&mut self, s: &Settings) {
        self.keymap = Keymap::from_settings(&s.keys);
        if let Some(b) = &s.brush {
            self.tools.brush = b.clone();
        }
        if let Some(b) = &s.eraser {
            self.tools.eraser = b.clone();
        }
        if let Some(folder) = self.settings_path.as_ref().and_then(|p| p.parent()) {
            self.ui.library.load(folder.join("brushes"));
        }
        // Earlier versions kept one's own brushes with the settings.
        if !s.brushes.is_empty() {
            let missing: Vec<_> =
                s.brushes.iter().filter(|b| self.ui.library.find(sets::MINE, &b.name).is_none_or(|o| o != *b)).cloned().collect();
            let (_, kept) = self.ui.library.add_mine(missing);
            self.brushes_kept(kept);
        }
        self.tools.recent = s.colors.recent.iter().filter_map(|c| Rgba::parse_hex(c)).take(16).collect();
        if let Some(c) = Rgba::parse_hex(&s.colors.background) {
            self.set_bg(c);
        }
        if let Some(c) = Rgba::parse_hex(&s.colors.foreground) {
            self.set_fg(c);
        }
        self.ui.picker.selector = s.colors.selector;
        self.ui.picker.model = s.colors.sliders;
        self.ui.palettes = s
            .colors
            .palettes
            .iter()
            .map(|p| Palette { name: p.name.clone(), colors: p.colors.iter().filter_map(|c| Rgba::parse_hex(c)).collect() })
            .collect();
        self.ui.palette = self.ui.palettes.iter().position(|p| p.name == s.colors.palette && !p.name.is_empty()).map_or(0, |i| i + 1);
        self.ui.gradients = s.colors.gradients.iter().map(|g| g.gradient()).collect();
        self.ui.gradient = self.ui.gradients.iter().position(|g| g.name == s.colors.gradient).unwrap_or(0);
        self.tools.fill = s.tools.fill;
        self.tools.gradient = s.tools.gradient;
        self.tools.select = s.tools.select;
        self.tools.transform = s.tools.transform;
        self.tools.text = s.tools.text.clone();
        self.tools.vector = s.tools.shapes;
        self.ui.tool_tab = s.tools.tab;
        if !s.tools.tab.tools().contains(&self.tools.tool) {
            self.tools.tool = s.tools.tab.tools()[0];
        }
        self.tools.pixel = s.tools.pixel.clone();
        self.tools.tile_mode = s.tools.tile_mode;
        self.tools.tile_editing = s.tools.tile_editing;
        self.tools.pick_merged = s.tools.pick_from_all_layers;
        self.tools.shape_from_center = s.tools.shapes_from_centre;
        self.tools.scale_filter = s.tools.scale_filter;
        self.dialogs.colouring.how = s.tools.colouring.sane();
        self.tablet.curve = s.tablet.curve;
        self.tablet.buttons = s.tablet.buttons;
        self.taps.on = s.tablet.taps;
        self.ui.ring_brushes = s.ring_brushes.clone();
        self.ui.used_brushes = s.used_brushes.clone();
        self.ui.pixel_grid = s.view.pixel_grid;
        self.ui.tile_grid = s.view.tile_grid;
        (self.ui.rulers, self.ui.rulers_hold) = (s.view.rulers, s.view.rulers_hold);
        self.ui.line_up = s.view.line_up;
        self.ui.onion = s.view.onion;
        self.set_screen(s.view.screen.clone());
        self.set_proof(s.view.proof.clone());
        self.print_choice = s.view.print.clone();
        self.copy_choice = s.view.copy.clone();
        self.ui.deep_new = s.files.sixteen_bits;
        let sizes = crate::paper::RANGE;
        self.ui.ppi_new = if s.files.ppi.is_finite() { s.files.ppi.clamp(*sizes.start(), *sizes.end()) } else { crate::paper::USUAL };
        self.ui.unit = s.files.unit;
        self.name_pattern = s.files.name_pattern.clone();
        self.copies.every = s.files.recovery_minutes;
        self.record_new = s.files.record_new;
        self.film_side = s.files.film_side.clamp(64, crate::video::LARGEST);
        self.window = s.window.clone();
        self.ui.show_panels = s.window.panels;
        self.ui.right_tab = s.window.right_tab;
        self.ui.layers_height = s.window.layers_height;
        self.ui.maximize_images = s.window.maximize_images;
        self.ui.timeline = s.window.timeline;
        self.ui.timeline_height = s.window.timeline_height;
        self.recent_files = s.recent_files.clone();
        self.routines = s.steps.clone();
        self.interface = s.interface.clone();
    }

    /// Write the settings file if anything in it has changed: at most once
    /// a second, and not while a slider is being dragged.
    fn store_settings(&mut self, ctx: Option<&egui::Context>) {
        let Some(path) = self.settings_path.clone() else { return };
        let current = self.settings();
        if current == self.saved {
            return;
        }
        if let Some(ctx) = ctx {
            let wait = self.saved_at + 1.0 - self.now;
            if wait > 0.0 || ctx.input(|i| i.pointer.any_down()) {
                ctx.request_repaint_after(std::time::Duration::from_secs_f64(wait.clamp(0.1, 1.0)));
                return;
            }
        }
        if let Err(e) = current.save(&path) {
            log::warn!("cannot write settings to {}: {e}", path.display());
        }
        // Even after a failure: do not try again until something changes.
        self.saved = current;
        self.saved_at = self.now;
    }

    fn note_recent(&mut self, path: &std::path::Path) {
        let path = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
        self.recent_files.retain(|p| *p != path);
        self.recent_files.insert(0, path);
        self.recent_files.truncate(settings::RECENT_FILES);
    }

    // ----- documents and views -------------------------------------------

    fn add_document(&mut self, mut doc: Document) -> DocId {
        doc.id = self.fresh_id();
        let id = doc.id;
        self.docs.push(DocEntry::new(doc));
        self.add_view(id);
        id
    }

    fn new_document(&mut self, w: i32, h: i32, background: Option<Rgba>) -> DocId {
        self.new_document_in(w, h, background, ColorSpace::srgb())
    }

    /// What sizes are told in. Pixel art is never on paper.
    fn unit(&self) -> crate::paper::Unit {
        if self.pixel_mode() { Default::default() } else { self.ui.unit }
    }

    fn new_document_in(&mut self, w: i32, h: i32, background: Option<Rgba>, space: ColorSpace) -> DocId {
        let name = self.untitled_name(&self.name_pattern, None);
        let mut doc = Document::new_in(0, name, w, h, background, space);
        doc.state.deep = self.ui.deep_new;
        // Pixel art is not for any size of paper.
        doc.state.ppi = (!self.pixel_mode()).then_some(self.ui.ppi_new);
        if self.record_new {
            doc.recording = Some(Arc::new(crate::timelapse::Recording::new(w, h, self.film_side)));
        }
        self.add_document(doc)
    }

    /// What a new image is called: the pattern filled in, and not a name
    /// that another open image or a file saved lately has. `renaming` is an
    /// image whose own name does not count.
    fn untitled_name(&self, pattern: &str, renaming: Option<DocId>) -> String {
        let stem = |name: &str| std::path::Path::new(name).file_stem().and_then(|n| n.to_str()).unwrap_or(name).to_owned();
        let mut used: Vec<String> = Vec::new();
        for d in self.docs.iter().map(|e| &e.doc).filter(|d| Some(d.id) != renaming) {
            // Only a saved image's name has an extension to leave off.
            used.push(if d.path.is_some() { stem(&d.name) } else { d.name.clone() });
        }
        used.extend(self.recent_files.iter().filter_map(|p| Some(stem(p.file_name()?.to_str()?))));
        filename::make(pattern, filename::Moment::now(), |name| used.iter().any(|u| u == name))
    }

    /// Call new images something else from now on, and the open ones that
    /// were never saved too.
    fn set_name_pattern(&mut self, pattern: String) {
        self.name_pattern = pattern;
        for i in 0..self.docs.len() {
            let d = &self.docs[i].doc;
            if d.path.is_none() {
                let name = self.untitled_name(&self.name_pattern, Some(d.id));
                self.docs[i].doc.name = name;
            }
        }
    }

    fn add_view(&mut self, doc: DocId) -> Option<ViewId> {
        let di = self.doc_index(doc)?;
        let size = vec2(self.docs[di].doc.width() as f32, self.docs[di].doc.height() as f32);
        let ordinal = self.views.iter().filter(|v| v.doc == doc).map(|v| v.ordinal).max().unwrap_or(0) + 1;
        let id = self.fresh_id();
        let mut view = View::new(id, doc, size, ordinal);
        view.maximized = self.ui.maximize_images;
        if (self.pixel_mode() || self.docs[di].doc.state.is_pixel_art()) && size.max_elem() <= 512.0 {
            // Pixel art is looked at up close.
            (view.fit_cap, view.whole) = (32.0, true);
        }
        self.views.push(view);
        self.active = Some(id);
        Some(id)
    }

    fn open_paths(&mut self, paths: &[PathBuf]) {
        let (brushes, paths): (Vec<&PathBuf>, Vec<&PathBuf>) = paths.iter().partition(|p| sets::holds_brushes(p));
        if !brushes.is_empty() {
            self.cmds.push(Cmd::ReadBrushes(brushes.into_iter().cloned().collect()));
        }
        let (gradients, paths): (Vec<&PathBuf>, Vec<&PathBuf>) = paths.into_iter().partition(|p| ramps::is_one(p));
        if !gradients.is_empty() {
            self.import_gradients(&gradients.into_iter().cloned().collect::<Vec<_>>());
            self.dialogs.gradients.open = true;
        }
        let (palettes, paths): (Vec<&PathBuf>, Vec<&PathBuf>) = paths.into_iter().partition(|p| swatches::is_one(p));
        palettes.into_iter().for_each(|p| self.import_palette(p));
        let (sounds, paths): (Vec<&PathBuf>, Vec<&PathBuf>) = paths.into_iter().partition(|p| sound::is_one(p));
        if !sounds.is_empty() {
            let sounds: Vec<PathBuf> = sounds.into_iter().cloned().collect();
            match self.active_doc().map(|d| d.id) {
                Some(doc) => self.import_sounds(doc, &sounds),
                None => self.notify("Open an image first: a sound goes with an animation"),
            }
        }
        for path in paths {
            // A file that is already open gets its window raised instead.
            if let Some(entry) = self.docs.iter().find(|e| e.doc.path.as_deref() == Some(path.as_path())) {
                let doc = entry.doc.id;
                if let Some(v) = self.views.iter().find(|v| v.doc == doc) {
                    self.cmds.push(Cmd::Activate(v.id));
                }
                continue;
            }
            match io::load_noted(path, 0) {
                Ok((doc, note)) => {
                    if let Some(note) = note {
                        self.notify(format!("Opened {}. {note}", doc.name));
                    }
                    let frames = doc.state.frames.len();
                    if frames > 1 && !io::keeps_frames(path) && !io::only_read(path) {
                        self.notify(format!("Opened {} frames of {}. They can be saved as .ora, .kra or .gif.", frames, path.display()));
                    }
                    self.add_document(doc);
                    self.note_recent(path);
                }
                Err(e) => {
                    log::warn!("cannot open {}: {e}", path.display());
                    self.dialogs.error = Some(format!("Could not open {}:\n{e}", path.display()));
                }
            }
        }
    }

    /// Save a document to its file, asking for one if it has none.
    fn save_doc(&mut self, ctx: &egui::Context, doc: DocId, force_ask: bool) {
        let Some(di) = self.doc_index(doc) else { return };
        let animated = self.docs[di].doc.state.animated();
        match self.docs[di].doc.path.clone() {
            // One frame does not go over a file without asking: that may be
            // a sheet the frames were cut from, or another animation.
            Some(path) if !force_ask && (!animated || io::keeps_frames(&path)) => self.save_doc_to(doc, path),
            _ => self.ask_save(ctx, doc),
        }
    }

    fn ask_open(&mut self, ctx: &egui::Context) {
        if self.simple_dialogs {
            let mut text = start_folder().display().to_string();
            if !text.ends_with(std::path::MAIN_SEPARATOR) {
                text.push(std::path::MAIN_SEPARATOR);
            }
            self.dialogs.path = Some(dialogs::PathDialog { purpose: dialogs::PathPurpose::Open, text, focus: true });
            return;
        }
        if self.native_dialog_open {
            return;
        }
        self.native_dialog_open = true;
        let (tx, ctx) = (self.file_tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let all: Vec<&str> = io::readable().collect();
            let dialog = rfd::AsyncFileDialog::new().set_title("Open image").add_filter("Images", &all).add_filter("All files", &["*"]);
            let result = match pollster::block_on(dialog.pick_files()) {
                Some(files) => FileResult::Open(files.iter().map(|f| f.path().to_owned()).collect()),
                None => FileResult::Cancelled,
            };
            let _ = tx.send(result);
            ctx.request_repaint();
        });
    }

    fn ask_save(&mut self, ctx: &egui::Context, doc: DocId) {
        let Some(di) = self.doc_index(doc) else { return };
        let d = &self.docs[di].doc;
        let layered = d.state.needs_layers();
        // The file to go over again, if it can hold the image.
        let own = d.path.as_ref().filter(|p| !d.state.animated() || io::keeps_frames(p));
        let suggested = match own {
            Some(p) => p.file_name().and_then(|n| n.to_str()).unwrap_or("image.png").to_owned(),
            None => {
                let name = d.path.as_ref().and_then(|p| p.file_stem()?.to_str()).unwrap_or(&d.name);
                format!("{name}.{}", if layered { "ora" } else { "png" })
            }
        };
        let folder = d.path.as_ref().and_then(|p| p.parent().map(|p| p.to_owned()));
        if self.simple_dialogs {
            let folder = folder.unwrap_or_else(start_folder);
            let mut suggested = suggested;
            if own.is_none() {
                // Not a name that would write over something there.
                let (stem, extension) = suggested.rsplit_once('.').unwrap_or((&suggested, "png"));
                let mut names = (1..).map(|n| if n == 1 { format!("{stem}.{extension}") } else { format!("{stem}-{n}.{extension}") });
                suggested = names.find(|name| !folder.join(name).exists()).unwrap();
            }
            let text = folder.join(&suggested).display().to_string();
            self.dialogs.path = Some(dialogs::PathDialog { purpose: dialogs::PathPurpose::Save(doc), text, focus: true });
            return;
        }
        if self.native_dialog_open {
            return;
        }
        self.native_dialog_open = true;
        let (tx, ctx) = (self.file_tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let mut dialog = rfd::AsyncFileDialog::new()
                .set_title("Save image")
                .set_file_name(suggested)
                .add_filter("OpenRaster, keeps layers and frames (*.ora)", &["ora"])
                .add_filter("PNG (*.png)", &["png"])
                .add_filter("Photoshop, keeps layers (*.psd)", &["psd"])
                .add_filter("Krita, keeps layers and frames (*.kra)", &["kra"])
                .add_filter("GIMP, keeps layers (*.xcf)", &["xcf"])
                .add_filter("SVG, keeps shapes (*.svg)", &["svg"])
                .add_filter("JPEG (*.jpg)", &["jpg", "jpeg"])
                .add_filter("WebP (*.webp)", &["webp"])
                .add_filter("GIF, keeps frames (*.gif)", &["gif"])
                .add_filter("Other image formats", &["bmp", "tga", "tif", "tiff", "qoi"]);
            if let Some(folder) = folder {
                dialog = dialog.set_directory(folder);
            }
            let result = match pollster::block_on(dialog.save_file()) {
                Some(file) => FileResult::SaveAs(doc, file.path().to_owned()),
                None => FileResult::Cancelled,
            };
            let _ = tx.send(result);
            ctx.request_repaint();
        });
    }

    fn poll_file_results(&mut self) {
        self.poll_brushes();
        while let Ok(result) = self.file_rx.try_recv() {
            self.native_dialog_open = false;
            self.file_result(result);
        }
    }

    fn file_result(&mut self, result: FileResult) {
        match result {
            FileResult::Open(paths) => self.open_paths(&paths),
            FileResult::SaveAs(doc, path) => self.save_doc_to(doc, path),
            FileResult::Profile(path) => {
                if let Some(d) = &mut self.dialogs.color_space {
                    d.load(&path);
                } else if let Some(d) = &mut self.dialogs.screen {
                    d.load(&path);
                } else if let Some(d) = &mut self.dialogs.proof {
                    d.picker.load(&path);
                } else if let Some(d) = &mut self.dialogs.print {
                    d.picker.load(&path);
                }
            }
            FileResult::ImportPalette(path) => self.import_palette(&path),
            FileResult::ImportGradients(paths) => self.import_gradients(&paths),
            FileResult::ExportGradients(path) => self.export_gradients(path),
            FileResult::StepFiles(paths) => self.add_step_files(paths),
            FileResult::StepFolder(path) => self.set_step_folder(path),
            FileResult::Steps(paths) => self.import_steps(paths),
            FileResult::ExportSteps(which, path) => self.export_steps(which, path),
            FileResult::BrushTip(path) => self.tip_from_file(&path),
            FileResult::BrushPaper(path) => self.paper_from_file(&path),
            FileResult::Pattern(path) => self.pattern_from_file(&path),
            FileResult::Likeness(path) => self.colours_from_file(&path),
            FileResult::Brushes(paths) => self.cmds.push(Cmd::ReadBrushes(paths)),
            FileResult::ExportBrushes(set, mut path) => {
                if path.extension().is_none() {
                    path.set_extension(sets::EXTENSION);
                }
                match self.ui.library.export(set, &path) {
                    Ok(()) => self.notify(format!("Saved the brushes to {}", path.display())),
                    Err(e) => self.dialogs.error = Some(format!("Could not save {}:\n{e}.", path.display())),
                }
            }
            FileResult::ExportPalette(path) => self.export_palette(path),
            FileResult::Export(doc, what, path) => self.export(doc, what, &path),
            FileResult::Tiles(doc, path) => self.import_tiles(doc, &path),
            FileResult::Frames(doc, paths) => self.import_frames(doc, paths),
            FileResult::Sounds(doc, paths) => self.import_sounds(doc, &paths),
            FileResult::References(paths) => self.cmds.push(Cmd::References(paths)),
            FileResult::Cancelled => {}
        }
    }

    /// Ask for a file to export something of an image to, or to take tiles
    /// or frames from.
    fn ask_file(&mut self, ctx: &egui::Context, purpose: dialogs::PathPurpose) {
        use dialogs::{ExportKind, PathPurpose};
        let doc = match purpose {
            PathPurpose::Export(doc, _)
            | PathPurpose::ImportTiles(doc)
            | PathPurpose::ImportFrames(doc)
            | PathPurpose::ImportSound(doc) => Some(doc),
            _ => self.active_doc().map(|d| d.id),
        };
        let d = doc.and_then(|doc| self.doc_index(doc)).map(|di| &self.docs[di].doc);
        let folder = d.and_then(|d| d.path.as_ref()?.parent()).map(PathBuf::from);
        // Only a saved image's name has an extension to leave off.
        let stem = d.map_or_else(String::new, |d| d.path.as_ref().and_then(|p| p.file_stem()?.to_str()).unwrap_or(&d.name).to_owned());
        let stem = match (purpose, d) {
            (PathPurpose::Export(_, ExportKind::Tileset(id)), Some(d)) => d.state.tileset(id).map_or(stem, |t| t.name.clone()),
            (PathPurpose::ExportSteps(i), _) => self.routines.get(i).map_or(stem, |r| r.name.replace(['/', '\\', ':'], "-")),
            (PathPurpose::ExportPalette, _) => self.current_palette().name.replace(['/', '\\', ':'], "-"),
            (PathPurpose::ExportGradients, _) => {
                self.ui.gradients.get(self.ui.gradient).map_or(stem, |g| g.name.replace(['/', '\\', ':'], "-"))
            }
            (PathPurpose::ExportBrushes(i), _) => self.ui.library.sets.get(i).map_or(stem, |s| s.name.clone()),
            _ => stem,
        };
        let extension = match purpose {
            PathPurpose::Export(_, what) => what.extension(),
            PathPurpose::ExportBrushes(_) => sets::EXTENSION,
            PathPurpose::ExportSteps(_) => crate::routine::EXTENSION,
            PathPurpose::ExportPalette => "gpl",
            PathPurpose::ExportGradients => "ggr",
            _ => "",
        };
        if self.simple_dialogs {
            let folder = folder.unwrap_or_else(start_folder);
            let text = if purpose.saves() {
                // Not a name that would write over something there.
                let mut names = (1..).map(|n| if n == 1 { format!("{stem}.{extension}") } else { format!("{stem}-{n}.{extension}") });
                let name = names.find(|name| !folder.join(name).exists()).unwrap();
                folder.join(name).display().to_string()
            } else {
                folder.join("").display().to_string()
            };
            self.dialogs.path = Some(dialogs::PathDialog { purpose, text, focus: true });
            return;
        }
        if self.native_dialog_open {
            return;
        }
        self.native_dialog_open = true;
        let (tx, ctx) = (self.file_tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let mut dialog = rfd::AsyncFileDialog::new().set_title(purpose.title());
            if let Some(folder) = folder {
                dialog = dialog.set_directory(folder);
            }
            if purpose == PathPurpose::ImportBrushes {
                dialog = dialog.add_filter("Brushes", sets::READABLE).add_filter("All files", &["*"]);
            } else if purpose == PathPurpose::ImportPalette {
                let all: Vec<&str> = swatches::READABLE.iter().copied().chain(io::readable()).collect();
                dialog = dialog.add_filter("Palettes and pictures", &all).add_filter("All files", &["*"]);
            } else if purpose == PathPurpose::ImportGradients {
                dialog = dialog.add_filter("Gradients", ramps::READABLE).add_filter("All files", &["*"]);
            } else if purpose == PathPurpose::ImportSteps {
                dialog = dialog.add_filter("Recorded steps", &[crate::routine::EXTENSION]).add_filter("All files", &["*"]);
            } else if matches!(purpose, PathPurpose::ImportSound(_)) {
                dialog = dialog.add_filter("Sounds", crate::sound::EXTENSIONS).add_filter("All files", &["*"]);
            } else if !purpose.saves() {
                let mut all: Vec<&str> = io::readable().collect();
                match purpose {
                    PathPurpose::BrushTip => all.extend(["gbr", "gih"]),
                    PathPurpose::BrushPaper | PathPurpose::Pattern => all.push("pat"),
                    _ => {}
                }
                dialog = dialog.add_filter("Images", &all).add_filter("All files", &["*"]);
            }
            let one = |f: rfd::FileHandle| f.path().to_owned();
            // Each kind of file is a choice, and the ending says which it is.
            let kinds = |dialog: rfd::AsyncFileDialog, all: &[(&str, &str)]| {
                let dialog = dialog.set_file_name(format!("{stem}.{extension}"));
                all.iter().fold(dialog, |d, (ending, name)| d.add_filter(format!("{name} (*.{ending})"), &[*ending]))
            };
            let result = match purpose {
                PathPurpose::ExportPalette => {
                    pollster::block_on(kinds(dialog, swatches::WRITABLE).save_file()).map(|f| FileResult::ExportPalette(one(f)))
                }
                PathPurpose::ImportPalette => pollster::block_on(dialog.pick_file()).map(|f| FileResult::ImportPalette(one(f))),
                PathPurpose::ExportGradients => {
                    pollster::block_on(kinds(dialog, ramps::WRITABLE).save_file()).map(|f| FileResult::ExportGradients(one(f)))
                }
                PathPurpose::ImportGradients => {
                    pollster::block_on(dialog.pick_files()).map(|f| FileResult::ImportGradients(f.into_iter().map(one).collect()))
                }
                PathPurpose::Export(doc, what) => {
                    let dialog = dialog.set_file_name(format!("{stem}.{extension}")).add_filter(format!("*.{extension}"), &[extension]);
                    pollster::block_on(dialog.save_file()).map(|f| FileResult::Export(doc, what, one(f)))
                }
                PathPurpose::ImportTiles(doc) => pollster::block_on(dialog.pick_file()).map(|f| FileResult::Tiles(doc, one(f))),
                PathPurpose::ImportFrames(doc) => {
                    pollster::block_on(dialog.pick_files()).map(|f| FileResult::Frames(doc, f.into_iter().map(one).collect()))
                }
                PathPurpose::ImportSound(doc) => {
                    pollster::block_on(dialog.pick_files()).map(|f| FileResult::Sounds(doc, f.into_iter().map(one).collect()))
                }
                PathPurpose::ExportBrushes(set) => {
                    let dialog = dialog.set_file_name(format!("{stem}.{extension}")).add_filter(format!("*.{extension}"), &[extension]);
                    pollster::block_on(dialog.save_file()).map(|f| FileResult::ExportBrushes(set, one(f)))
                }
                PathPurpose::ImportBrushes => {
                    pollster::block_on(dialog.pick_files()).map(|f| FileResult::Brushes(f.into_iter().map(one).collect()))
                }
                PathPurpose::ExportSteps(which) => {
                    let dialog = dialog.set_file_name(format!("{stem}.{extension}")).add_filter(format!("*.{extension}"), &[extension]);
                    pollster::block_on(dialog.save_file()).map(|f| FileResult::ExportSteps(which, one(f)))
                }
                PathPurpose::ImportSteps => {
                    pollster::block_on(dialog.pick_files()).map(|f| FileResult::Steps(f.into_iter().map(one).collect()))
                }
                PathPurpose::StepFiles => {
                    pollster::block_on(dialog.pick_files()).map(|f| FileResult::StepFiles(f.into_iter().map(one).collect()))
                }
                PathPurpose::StepFolder => pollster::block_on(dialog.pick_folder()).map(|f| FileResult::StepFolder(one(f))),
                PathPurpose::Likeness => pollster::block_on(dialog.pick_file()).map(|f| FileResult::Likeness(one(f))),
                PathPurpose::Pattern => pollster::block_on(dialog.pick_file()).map(|f| FileResult::Pattern(one(f))),
                PathPurpose::BrushPaper => pollster::block_on(dialog.pick_file()).map(|f| FileResult::BrushPaper(one(f))),
                PathPurpose::BrushTip => pollster::block_on(dialog.pick_file()).map(|f| FileResult::BrushTip(one(f))),
                _ => pollster::block_on(dialog.pick_files()).map(|f| FileResult::References(f.into_iter().map(one).collect())),
            };
            let _ = tx.send(result.unwrap_or(FileResult::Cancelled));
            ctx.request_repaint();
        });
    }

    /// Add images as frames of the active layer: every frame of those that
    /// have several.
    fn import_frames(&mut self, doc: DocId, mut paths: Vec<PathBuf>) {
        let Some(di) = self.doc_index(doc) else { return };
        // Numbered files come in order, however they were picked.
        paths.sort();
        let (w, h) = (self.docs[di].doc.width(), self.docs[di].doc.height());
        let space = self.docs[di].doc.state.space.clone();
        let mut pictures = Vec::new();
        for path in &paths {
            match io::load(path, 0) {
                Ok(from) => {
                    let convert = from.state.space.converter_to(&space);
                    for (flat, frame) in from.state.flat_frames().iter().zip(&from.state.frames) {
                        let flat = convert.as_ref().map_or_else(|| (**flat).clone(), |c| c.layer(flat));
                        pictures.push((flat.shifted(w, h, 0, 0), frame.duration));
                    }
                }
                Err(e) => {
                    self.dialogs.error = Some(format!("Could not open {}:\n{e}", path.display()));
                    return;
                }
            }
        }
        let wanted = pictures.len();
        let count = self.docs[di].doc.add_pictures(pictures);
        self.ui.timeline |= count > 0;
        self.notify(match count {
            0 => "Pick a layer of paint that is not still: the pictures go on it, one to a frame".to_owned(),
            n if n < wanted => format!("Added {n} of {wanted} pictures: an image can have no more frames"),
            n => format!("Added {n} picture{} as frames", if n == 1 { "" } else { "s" }),
        });
    }

    /// The palette the colour panel shows.
    fn current_palette(&self) -> std::borrow::Cow<'_, Palette> {
        match self.ui.palette.checked_sub(1).and_then(|i| self.ui.palettes.get(i)) {
            Some(p) => std::borrow::Cow::Borrowed(p),
            None => std::borrow::Cow::Owned(Palette::builtin()),
        }
    }

    /// Add a palette under a name no other has, and switch to it.
    fn add_palette(&mut self, mut palette: Palette) {
        let base = if palette.name.trim().is_empty() { "Palette".to_owned() } else { palette.name.trim().to_owned() };
        let taken = |name: &str| name == Palette::builtin().name || self.ui.palettes.iter().any(|p| p.name == name);
        palette.name = (1..).map(|n| if n == 1 { base.clone() } else { format!("{base} {n}") }).find(|name| !taken(name)).unwrap();
        self.ui.palettes.push(palette);
        self.ui.palette = self.ui.palettes.len();
        self.ui.palette_pick = None;
    }

    fn tip_from_file(&mut self, path: &std::path::Path) {
        let name = path.file_stem().and_then(|n| n.to_str()).unwrap_or("Picture");
        let extension = path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
        let read = if matches!(&*extension, "gbr" | "gih") {
            std::fs::read(path)
                .map_err(|e| e.to_string())
                .and_then(|bytes| crate::gimp::read_tip(&bytes, name))
                .map(|(tip, size, _)| (tip, size))
        } else {
            io::load_noted(path, 0).and_then(|(d, _)| tip_of(&d, name, d.bounds()))
        };
        match read {
            Ok(tip) => self.use_tip(tip),
            Err(e) => self.dialogs.error = Some(format!("Could not make a brush tip from {}:\n{e}.", path.display())),
        }
    }

    /// Make a tip of what the selection holds, or of the whole image.
    fn tip_from_image(&mut self) {
        let Some(d) = self.active_doc() else { return };
        let area = d.selection().map_or(d.bounds(), |s| s.bounds());
        match tip_of(d, d.name.rsplit_once('.').map_or(d.name.as_str(), |n| n.0), area) {
            Ok(tip) => self.use_tip(tip),
            Err(e) => self.notify(format!("No tip: {e}")),
        }
    }

    /// Give the brush in hand a tip of its own.
    fn use_tip(&mut self, (tip, size): (OwnTip, f32)) {
        let brush = self.tools.active_brush_mut();
        if !matches!(brush.engine, EngineKind::Stamp | EngineKind::Smudge | EngineKind::Retouch) {
            brush.engine = EngineKind::Stamp;
        }
        if brush.tip != Tip::Own {
            // Near enough to the picture to know it again.
            (brush.size, brush.spacing, brush.roundness) = (size.clamp(8.0, 200.0), brush.spacing.max(0.25), 1.0);
        }
        brush.tip = Tip::Own;
        let name = tip.name.clone();
        brush.own_tip = Some(Arc::new(tip));
        self.notify(format!("The brush has “{name}” for a tip now. Save it with the presets to keep it"));
    }

    /// Take the palette of a file, which can be a picture of few colours too.
    fn import_palette(&mut self, path: &std::path::Path) {
        let fallback = path.file_stem().and_then(|n| n.to_str()).unwrap_or("Imported");
        let read = if io::is_picture(path) && !swatches::is_one(path) {
            io::load(path, 0).and_then(|d| swatches::of_picture(&d, fallback))
        } else {
            std::fs::read(path).map_err(|e| e.to_string()).and_then(|bytes| swatches::read(&bytes, fallback))
        };
        match read {
            Ok(swatches::Taken { palette, of }) => {
                let count = palette.colors.len();
                self.add_palette(palette);
                let all = if of > count { format!("the first {count} of {of}") } else { count.to_string() };
                self.notify(format!("Imported {all} colours as “{}”", self.current_palette().name));
            }
            Err(e) => self.dialogs.error = Some(format!("Could not read a palette from {}:\n{e}.", path.display())),
        }
    }

    fn export_palette(&mut self, path: PathBuf) {
        let path = with_ending(path, "gpl");
        match swatches::write(&self.current_palette(), &ending_of(&path)).and_then(|b| std::fs::write(&path, b).map_err(|e| e.to_string()))
        {
            Ok(()) => self.notify(format!("Wrote the palette to {}", path.display())),
            Err(e) => self.dialogs.error = Some(format!("Could not write {}:\n{e}.", path.display())),
        }
    }

    /// Add the gradients of some files to the saved ones, and pick the first.
    fn import_gradients(&mut self, paths: &[PathBuf]) {
        let (before, mut simpler, mut left) = (self.ui.gradients.len(), 0, 0);
        for path in paths {
            let fallback = path.file_stem().and_then(|n| n.to_str()).unwrap_or("Imported");
            match std::fs::read(path).map_err(|e| e.to_string()).and_then(|bytes| ramps::read(&bytes, fallback)) {
                Ok(taken) => {
                    (simpler, left) = (simpler + taken.simpler, left + taken.left);
                    self.ui.gradients.extend(taken.gradients);
                }
                Err(e) => self.dialogs.error = Some(format!("Could not read a gradient from {}:\n{e}.", path.display())),
            }
        }
        let count = self.ui.gradients.len() - before;
        if count == 0 {
            return;
        }
        (self.ui.gradient, self.dialogs.gradients.stop) = (before, 0);
        self.tools.gradient.fade = Fade::Saved;
        let mut said = format!("Imported {count} gradient{}", if count == 1 { "" } else { "s" });
        if simpler > 0 {
            said.push_str(&format!(". {simpler} had more colours than one can have here, and come near to what they were"));
        }
        if left > 0 {
            said.push_str(&format!(". {left} made by chance were left out"));
        }
        self.notify(said);
    }

    /// Write the gradient that is picked, or for Photoshop all there are.
    fn export_gradients(&mut self, path: PathBuf) {
        let path = with_ending(path, "ggr");
        let ending = ending_of(&path);
        let some = if ending == "grd" {
            &self.ui.gradients[..]
        } else {
            self.ui.gradients.get(self.ui.gradient).map_or(&[][..], std::slice::from_ref)
        };
        match ramps::write(some, &ending).and_then(|b| std::fs::write(&path, b).map_err(|e| e.to_string())) {
            Ok(()) => {
                self.notify(format!("Wrote {} to {}", if some.len() == 1 { "the gradient" } else { "the gradients" }, path.display()))
            }
            Err(e) => self.dialogs.error = Some(format!("Could not write {}:\n{e}.", path.display())),
        }
    }

    /// Ask for an ICC profile file; the answer goes to the colour space dialog.
    fn ask_profile(&mut self, ctx: &egui::Context) {
        if self.native_dialog_open {
            return;
        }
        self.native_dialog_open = true;
        let (tx, ctx) = (self.file_tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let dialog = rfd::AsyncFileDialog::new()
                .set_title("Colour profile")
                .add_filter("ICC profiles", &["icc", "icm"])
                .add_filter("All files", &["*"]);
            let result = match pollster::block_on(dialog.pick_file()) {
                Some(file) => FileResult::Profile(file.path().to_owned()),
                None => FileResult::Cancelled,
            };
            let _ = tx.send(result);
            ctx.request_repaint();
        });
    }

    /// Remove a document and its views without asking.
    fn remove_doc(&mut self, doc: DocId) {
        if self.drag.doc() == Some(doc) || self.drag.view().is_some_and(|v| self.view_index(v).is_some_and(|i| self.views[i].doc == doc)) {
            self.cancel_drag();
        }
        self.views.retain(|v| v.doc != doc);
        self.docs.retain(|e| e.doc.id != doc);
        self.skins.retain(|s| s.doc != doc);
        self.recorder.forget(doc);
        self.tile_sheets.retain(|s| s.doc != doc);
        if self.tools.clone_source.is_some_and(|(d, _)| d == doc) {
            self.tools.clone_source = None;
        }
        if self.last_stroke_end.is_some_and(|(d, _)| d == doc) {
            self.last_stroke_end = None;
        }
        if self.active.is_some_and(|a| self.view_index(a).is_none()) {
            self.active = self.views.last().map(|v| v.id);
        }
    }

    /// Close documents, asking about unsaved changes first.
    fn request_close(&mut self, docs: Vec<DocId>, quit: bool) {
        let mut queue = Vec::new();
        for doc in docs {
            match self.doc_index(doc) {
                Some(di) if self.docs[di].doc.is_modified() => queue.push(doc),
                Some(_) if !quit => self.remove_doc(doc),
                _ => {}
            }
        }
        if queue.is_empty() {
            if quit {
                self.allow_quit = true;
            }
        } else {
            if let Some(v) = self.views.iter().find(|v| v.doc == queue[0]) {
                self.cmds.push(Cmd::Activate(v.id));
            }
            self.pending_close = Some(PendingClose { queue, quit });
        }
    }

    /// The document at the head of the close queue has been dealt with.
    fn finish_pending_close(&mut self, doc: DocId) {
        self.remove_doc(doc);
        let Some(pending) = self.pending_close.as_mut() else { return };
        pending.queue.retain(|d| *d != doc);
        if let Some(next) = pending.queue.first().copied() {
            if let Some(v) = self.views.iter().find(|v| v.doc == next) {
                self.cmds.push(Cmd::Activate(v.id));
            }
        } else {
            if pending.quit {
                self.allow_quit = true;
            }
            self.pending_close = None;
        }
    }

    // ----- window arrangement --------------------------------------------

    fn tile_views(&mut self) {
        let n = self.views.len();
        if n == 0 {
            return;
        }
        let cols = (n as f32).sqrt().ceil() as usize;
        let rows = n.div_ceil(cols);
        let area = self.mdi_rect;
        let cell = vec2(area.width() / cols as f32, area.height() / rows as f32);
        for (i, v) in self.views.iter_mut().enumerate() {
            let (c, r) = (i % cols, i / cols);
            // The last row shares the width among however many windows it has.
            let in_row = if r == rows - 1 { n - r * cols } else { cols };
            let w = area.width() / in_row as f32;
            let min = area.min + vec2(c as f32 * w, r as f32 * cell.y);
            v.maximized = false;
            v.place = Some((Rect::from_min_size(min, vec2(w, cell.y)).shrink(2.0), 3));
            v.auto_fit = true;
        }
    }

    fn cascade_views(&mut self) {
        let area = self.mdi_rect;
        let size = (area.size() * 0.66).max(vec2(240.0, 200.0)).min(area.size());
        let step = 30.0;
        let room = ((area.size() - size) / step).max(Vec2::splat(1.0));
        let wrap = room.x.min(room.y).floor().max(1.0) as usize + 1;
        for (i, v) in self.views.iter_mut().enumerate() {
            let offset = (i % wrap) as f32 * step;
            v.maximized = false;
            v.place = Some((Rect::from_min_size(area.min + Vec2::splat(offset + 4.0), size), 3));
            v.auto_fit = true;
        }
    }

    // ----- commands ------------------------------------------------------

    fn run_commands(&mut self, ctx: &egui::Context) {
        if !self.cmds.is_empty() {
            // Commands act on the image proper, not on a previewed line.
            self.clear_hover();
        }
        // Commands may queue further commands; those run next frame.
        for cmd in std::mem::take(&mut self.cmds) {
            let before = self.recorded_depth();
            self.run(ctx, cmd.clone());
            self.record_command(&cmd, before);
        }
        self.watch_recording();
    }

    fn with_view(&mut self, f: impl FnOnce(&mut View, Rect, Vec2, f32), ctx: &egui::Context) {
        let Some(vi) = self.active_view_index() else { return };
        let Some(di) = self.doc_index(self.views[vi].doc) else { return };
        let size = vec2(self.docs[di].doc.width() as f32, self.docs[di].doc.height() as f32);
        let v = &mut self.views[vi];
        let rect = v.canvas_rect;
        if rect.is_positive() {
            f(v, rect, size, ctx.pixels_per_point());
        }
    }

    fn run(&mut self, ctx: &egui::Context, cmd: Cmd) {
        // Editing commands wait until the stroke in progress is finished.
        let busy = !self.drag.is_none();
        let edits = !matches!(
            cmd,
            Cmd::ZoomIn
                | Cmd::ZoomOut
                | Cmd::ZoomActual
                | Cmd::ZoomFit
                | Cmd::RotateView(_)
                | Cmd::ResetRotation
                | Cmd::MirrorView
                | Cmd::CancelDrag
                | Cmd::SwapColors
                | Cmd::DefaultColors
                | Cmd::Activate(_)
        );
        if busy && edits {
            return;
        }
        if edits && !matches!(cmd, Cmd::Copy | Cmd::CopyMerged | Cmd::NewView | Cmd::Undo) {
            self.docs.iter_mut().for_each(|d| d.doc.dry());
        }
        if (edits && cmd != Cmd::Frames(timeline::FrameCmd::Play)) || cmd == Cmd::CancelDrag {
            self.stop_playing();
        }
        // Pixels the transform tool holds are settled before anything else
        // changes the image: undoing gives the transform up, any other
        // edit keeps it.
        if self.transform_pending() {
            match cmd {
                Cmd::Undo => {
                    self.cancel_transform();
                    self.notify("Transform cancelled");
                    return;
                }
                Cmd::CancelDrag if !busy => {
                    self.cancel_transform();
                    self.notify("Transform cancelled");
                    return;
                }
                _ if edits => self.apply_transform(),
                _ => {}
            }
        }
        if cmd == Cmd::CancelDrag && !busy && self.crop_pending() {
            self.crop_reset();
            return;
        }
        // What is done to rows is done to the image's own: the one that the
        // selection is painted on can only be taken away.
        let rows = match cmd {
            Cmd::LayerDelete => self.active_doc().is_some_and(|d| d.active_layer().quick.is_none()),
            Cmd::LayerAdd
            | Cmd::LayerDuplicate
            | Cmd::LayerMergeDown
            | Cmd::LayerMove(_)
            | Cmd::LayerGroup
            | Cmd::LayerUngroup
            | Cmd::LayerAddVector
            | Cmd::LayerAdjust(_)
            | Cmd::LayerClip
            | Cmd::LayerRasterise
            | Cmd::MaskAdd
            | Cmd::MaskDelete
            | Cmd::MaskApply
            | Cmd::MaskToggle
            | Cmd::MaskSelect
            | Cmd::MaskEdit(_)
            | Cmd::Flatten
            | Cmd::SelectLayer
            | Cmd::TilemapDialog(_)
            | Cmd::ReduceDialog { .. }
            | Cmd::TraceDialog
            | Cmd::SelectToShape
            | Cmd::SelectStroke
            | Cmd::ReshapeDialog(_)
            | Cmd::Mend
            | Cmd::PlaySteps(_)
            | Cmd::ColoursDialog => true,
            _ => false,
        };
        if rows {
            self.edit_doc(|d| {
                d.paint_selection(false);
            });
        }
        // The same of a lasso that is laid point by point.
        if self.lasso.is_some() {
            match cmd {
                Cmd::Undo => return self.lasso_back(),
                Cmd::CancelDrag if !busy => {
                    self.lasso = None;
                    return;
                }
                _ => {}
            }
        }
        // A path the pen is drawing: undoing takes its last node back, any
        // other edit finishes it.
        if self.pen.is_some() {
            match cmd {
                Cmd::Undo => return self.pen_back(),
                Cmd::CancelDrag if !busy => {
                    self.pen_cancel();
                    self.notify("Path cancelled");
                    return;
                }
                _ if edits => self.pen_finish(),
                _ => {}
            }
        }
        // The same for a text that is being written.
        if self.text_pending() {
            match cmd {
                Cmd::Undo => return self.text_back(false),
                Cmd::Redo => return self.text_back(true),
                Cmd::CancelDrag if !busy => {
                    self.cancel_text();
                    self.notify("Text cancelled");
                    return;
                }
                _ if edits => self.apply_text(),
                _ => {}
            }
        }
        match cmd {
            Cmd::NewDialog => {
                self.dialogs.new_image = Some(dialogs::NewImage::new(self.ui.deep_new, self.pixel_mode(), self.unit(), self.ui.ppi_new))
            }
            Cmd::Open => self.ask_open(ctx),
            Cmd::References(paths) => self.open_references(ctx, paths, false),
            Cmd::OpenPaths(paths) => self.open_paths(&paths),
            Cmd::Save | Cmd::SaveAs => {
                if let Some(doc) = self.active_doc().map(|d| d.id) {
                    self.save_doc(ctx, doc, cmd == Cmd::SaveAs);
                }
            }
            Cmd::CloseView(id) => {
                let Some(vi) = self.view_index(id) else { return };
                let doc = self.views[vi].doc;
                if self.views.iter().filter(|v| v.doc == doc).count() > 1 {
                    // Other windows still show the document: just drop this one.
                    self.views.remove(vi);
                    if self.active == Some(id) {
                        self.active = self.views.iter().rev().find(|v| v.doc == doc).map(|v| v.id);
                    }
                } else {
                    self.request_close(vec![doc], false);
                }
            }
            Cmd::CloseActive => {
                if let Some(id) = self.active {
                    self.run(ctx, Cmd::CloseView(id));
                }
            }
            Cmd::CloseAll => {
                let docs = self.docs.iter().map(|e| e.doc.id).collect();
                self.request_close(docs, false);
            }
            Cmd::Quit => {
                let docs = self.docs.iter().map(|e| e.doc.id).collect();
                self.request_close(docs, true);
            }
            Cmd::Undo => {
                if let Some(doc) = self.active_doc_mut()
                    && let Some(label) = doc.undo_label().map(str::to_owned)
                {
                    doc.undo();
                    self.notify(format!("Undid {label}"));
                }
            }
            Cmd::Redo => {
                if let Some(doc) = self.active_doc_mut()
                    && let Some(label) = doc.redo_label().map(str::to_owned)
                {
                    doc.redo();
                    self.notify(format!("Redid {label}"));
                }
            }
            Cmd::HistoryGoto(depth) => {
                if let Some(doc) = self.active_doc_mut() {
                    match doc.go_to(depth) {
                        0 => {}
                        n if n < 0 => self.notify(format!("Went back {} step{}", -n, if n == -1 { "" } else { "s" })),
                        n => self.notify(format!("Went forward {n} step{}", if n == 1 { "" } else { "s" })),
                    }
                }
            }
            Cmd::NewView => {
                if let Some(doc) = self.active_doc().map(|d| d.id) {
                    self.add_view(doc);
                }
            }
            Cmd::Tile => self.tile_views(),
            Cmd::Cascade => self.cascade_views(),
            Cmd::ToggleMaximize => {
                if let Some(vi) = self.active_view_index() {
                    let v = &mut self.views[vi];
                    if v.maximized {
                        v.maximized = false;
                        v.place = v.restore.take().map(|r| (r, 3));
                    } else {
                        v.restore = v.window_rect.is_positive().then_some(v.window_rect);
                        v.maximized = true;
                    }
                }
            }
            Cmd::Activate(id) => {
                if let Some(vi) = self.view_index(id) {
                    self.active = Some(id);
                    ctx.move_to_top(self.views[vi].layer_id());
                }
            }
            Cmd::ZoomIn => self.with_view(|v, r, _, _| v.zoom_step(r, r.center(), true), ctx),
            Cmd::ZoomOut => self.with_view(|v, r, _, _| v.zoom_step(r, r.center(), false), ctx),
            Cmd::ZoomActual => self.with_view(|v, r, _, ppp| v.actual_size(r, ppp), ctx),
            Cmd::ZoomFit => self.with_view(
                |v, r, size, _| {
                    v.fit_cap = f32::INFINITY;
                    v.auto_fit = true;
                    v.fit(r, size);
                },
                ctx,
            ),
            Cmd::RotateView(delta) => self.with_view(|v, r, _, _| v.rotate_about(r, r.center(), delta), ctx),
            Cmd::ResetRotation => self.with_view(
                |v, r, _, _| {
                    let back = -v.rotation;
                    v.rotate_about(r, r.center(), back);
                    v.rotation = 0.0;
                },
                ctx,
            ),
            Cmd::MirrorView => self.with_view(|v, _, _, _| v.toggle_mirror(), ctx),
            Cmd::LayerAdd => self.edit_doc(|d| d.add_layer()),
            Cmd::LayerDuplicate => self.edit_doc(|d| d.duplicate_layer()),
            Cmd::LayerDelete if self.active_doc().is_some_and(|d| d.picks_locked()) => self.notify(LOCKED),
            Cmd::LayerDelete => self.edit_doc(|d| d.delete_layer()),
            Cmd::LayerMergeDown => self.edit_doc(|d| d.merge_down()),
            Cmd::LayerMove(delta) => self.edit_doc(|d| d.move_layer(delta)),
            Cmd::LayerGroup => {
                let mut done = true;
                self.edit_doc(|d| done = d.group_layer());
                if !done {
                    self.notify("Groups cannot go any deeper than this");
                }
            }
            Cmd::LayerUngroup => {
                let mut done = true;
                self.edit_doc(|d| done = d.ungroup());
                if !done {
                    self.notify("This layer is not in a group");
                }
            }
            Cmd::LayerAddVector => {
                self.edit_doc(|d| d.add_vector_layer());
                self.notify("A layer for shapes. The Vector tab's tools draw on it.");
            }
            Cmd::ReferenceOpen => self.ask_file(ctx, dialogs::PathPurpose::Reference),
            Cmd::LayerAdjust(kind) => {
                let effect = self.first_of(kind);
                self.edit_doc(|d| d.add_adjustment(effect));
                self.notify(if kind.has_options() {
                    "An adjustment of everything below it: set it in the Layers panel. Give it a mask to say where it works."
                } else {
                    "An adjustment of everything below it. Give it a mask to say where it works."
                });
            }
            Cmd::LayerClip => {
                let mut done = true;
                self.edit_doc(|d| done = d.toggle_clip());
                if !done {
                    self.notify("There is no layer below this one to clip it to");
                }
            }
            Cmd::LayerTurn(how) => self.turn_picked(how),
            Cmd::LayerRasterise => {
                let mut done = false;
                self.edit_doc(|d| done = d.rasterise_layer());
                self.notify(if done {
                    "The layer's shapes are paint now"
                } else {
                    "The layer is paint already: there are no shapes on it"
                });
            }
            Cmd::MaskAdd => {
                let mut selected = false;
                let mut done = false;
                self.edit_doc(|d| {
                    selected = d.selection().is_some();
                    done = d.add_mask();
                });
                self.notify(match (done, selected) {
                    (false, _) => "The layer has a mask already",
                    (true, true) => "Mask added: the layer shows where it was selected. Paint on the mask in black to hide, white to show.",
                    (true, false) => "Mask added. Paint on it in black to hide the layer, white to show it.",
                });
            }
            Cmd::MaskDelete | Cmd::MaskApply | Cmd::MaskToggle | Cmd::MaskSelect => {
                let mut done = true;
                self.edit_doc(|d| {
                    done = match cmd {
                        Cmd::MaskDelete => d.delete_mask(),
                        Cmd::MaskApply => d.apply_mask(),
                        Cmd::MaskToggle => d.toggle_mask(),
                        _ => d.select_mask(),
                    }
                });
                if !done {
                    self.notify(if cmd == Cmd::MaskApply {
                        "There is no mask on a layer of paint to apply"
                    } else {
                        "The layer has no mask"
                    });
                }
            }
            Cmd::MaskEdit(on) => {
                let mut has = true;
                self.edit_doc(|d| {
                    has = d.active_layer().mask.is_some();
                    d.cancel_stroke();
                    d.edit_mask = on && has;
                });
                if on && !has {
                    self.notify("The layer has no mask. Layer ▸ Add Mask gives it one.");
                }
            }
            // All commands do that first.
            Cmd::Dry => {}
            Cmd::LayerClear => {
                // With a shape picked, it is the shape that goes.
                if !self.vector_delete() && !self.ruler_delete() && self.can_edit() {
                    self.edit_doc(|d| d.clear_layer());
                }
            }
            Cmd::LayerFill => {
                let c = self.tools.fg;
                if self.can_edit() {
                    self.edit_doc(|d| d.fill_layer(c));
                }
            }
            Cmd::Flatten => self.edit_doc(|d| d.flatten()),
            Cmd::FlipH => self.edit_doc(|d| d.flip_horizontal()),
            Cmd::FlipV => self.edit_doc(|d| d.flip_vertical()),
            Cmd::Rotate90(clockwise) => {
                self.edit_doc(|d| d.rotate_quarter(clockwise));
                self.refit_active_doc();
            }
            Cmd::Trim => {
                let mut trimmed = false;
                self.edit_doc(|d| trimmed = d.trim_to_content());
                if trimmed {
                    self.refit_active_doc();
                } else {
                    self.notify("Nothing to trim");
                }
            }
            Cmd::Crop => {
                let mut cropped = false;
                self.edit_doc(|d| cropped = d.crop_to_selection());
                if cropped {
                    self.refit_active_doc();
                } else {
                    self.notify("Select the area to keep first");
                }
            }
            Cmd::SelectAll => {
                // While shapes are being arranged, all is all the shapes.
                if !self.vector_pick_all() {
                    self.edit_doc(|d| d.select_all());
                }
            }
            Cmd::Deselect => self.edit_doc(|d| {
                d.deselect();
            }),
            Cmd::InvertSelection => self.edit_doc(|d| d.invert_selection()),
            Cmd::SelectLayer => {
                let mut found = true;
                self.edit_doc(|d| found = d.select_layer_content());
                if !found {
                    self.notify("The layer has nothing on it to select");
                }
            }
            Cmd::ColoursDialog => self.open_colours(),
            Cmd::PaintSelection => {
                let Some(d) = self.active_doc_mut() else { return };
                let on = d.state.quick_mask().is_none();
                d.paint_selection(on);
                let selected = d.selection().is_some();
                let key = self.keymap.labels().get(&Action::SelectPaint).cloned().unwrap_or_default();
                match (on, selected) {
                    (true, _) => self.notify(format!("Black takes away from the selection, white adds to it. {key} when done.")),
                    (false, false) => self.notify("Nothing is selected"),
                    _ => {}
                }
            }
            Cmd::ReshapeDialog(kind) => match self.active_doc() {
                Some(d) if d.selection().is_some() => self.dialogs.reshape = Some(reshape::ReshapeDialog::new(d.id, kind)),
                Some(_) => self.notify("Nothing is selected"),
                None => {}
            },
            Cmd::EffectDialog(kind) => self.open_effect(kind),
            Cmd::Mend => self.open_mend(),
            Cmd::PlaySteps(which) => self.play_steps(Some(which)),
            Cmd::RepeatEffect => match self.last_effect.clone() {
                Some(effect) => self.run_effect(effect),
                None => self.notify("No filter has been used yet"),
            },
            Cmd::Copy | Cmd::Cut => self.copy(ctx, cmd == Cmd::Cut),
            Cmd::CopyMerged => match self.active_doc().map(Document::copy_merged) {
                Some(Some(clip)) => self.put_on_clipboard(ctx, clip, "Copied"),
                _ => self.notify("Nothing to copy: the image is empty there"),
            },
            Cmd::Paste | Cmd::Pasted => self.paste(ctx, cmd == Cmd::Paste),
            Cmd::CanvasSizeDialog => {
                if let Some(d) = self.active_doc() {
                    self.dialogs.canvas_size = Some(dialogs::CanvasSize::new(d, self.unit()));
                }
            }
            Cmd::ScaleImageDialog => {
                let filter = if self.pixel_mode() { crate::resample::Filter::Nearest } else { self.tools.scale_filter };
                if let Some(d) = self.active_doc() {
                    self.dialogs.scale_image = Some(dialogs::ScaleImage::new(d, self.unit(), filter));
                }
            }
            Cmd::ColorSpaceDialog => {
                if let Some(d) = self.active_doc() {
                    self.dialogs.color_space = Some(dialogs::SpaceDialog::new(d.id, &d.state.space));
                }
            }
            Cmd::SetDeep(deep) => {
                if let Some(d) = self.active_doc_mut()
                    && d.set_deep(deep)
                {
                    self.notify(if deep {
                        "PNG, TIFF and OpenRaster files of this image will keep 16 bits per channel"
                    } else {
                        "Files of this image will have 8 bits per channel"
                    });
                }
            }
            Cmd::SwapColors => {
                // The picker's memory of each colour changes hands with it.
                std::mem::swap(&mut self.tools.fg, &mut self.tools.bg);
                std::mem::swap(&mut self.ui.fg, &mut self.ui.bg);
                self.ui.hex = if self.ui.edit_bg { self.tools.bg.hex() } else { self.tools.fg.hex() };
            }
            Cmd::DefaultColors => {
                self.set_fg(Rgba::BLACK);
                self.set_bg(Rgba::WHITE);
            }
            Cmd::Frames(cmd) => self.frame_command(ctx, cmd),
            Cmd::Export(what) => {
                if let Some(doc) = self.active_doc().map(|d| d.id) {
                    self.ask_file(ctx, dialogs::PathPurpose::Export(doc, what));
                }
            }
            Cmd::ImportTiles | Cmd::ImportFrames => {
                if let Some(doc) = self.active_doc().map(|d| d.id) {
                    let tiles = cmd == Cmd::ImportTiles;
                    self.ask_file(
                        ctx,
                        if tiles { dialogs::PathPurpose::ImportTiles(doc) } else { dialogs::PathPurpose::ImportFrames(doc) },
                    );
                }
            }
            Cmd::ImportSound => {
                if let Some(doc) = self.active_doc().map(|d| d.id) {
                    self.ask_file(ctx, dialogs::PathPurpose::ImportSound(doc));
                }
            }
            Cmd::TilemapDialog(of_layer) => self.ask_tile_size(of_layer),
            Cmd::Outline(inside) => self.outline_layer(inside),
            Cmd::TakeColours(i) => self.take_colours(ctx, i),
            Cmd::PatternFile => self.ask_file(ctx, dialogs::PathPurpose::Pattern),
            Cmd::BrushPaper => self.ask_file(ctx, dialogs::PathPurpose::BrushPaper),
            Cmd::ImportBrushes => self.ask_file(ctx, dialogs::PathPurpose::ImportBrushes),
            Cmd::ExportBrushes(set) => self.ask_file(ctx, dialogs::PathPurpose::ExportBrushes(set)),
            Cmd::ReadBrushes(paths) => self.import_brushes(ctx, paths),
            Cmd::BrushTip { file: true } => self.ask_file(ctx, dialogs::PathPurpose::BrushTip),
            Cmd::BrushTip { file: false } => self.tip_from_image(),
            Cmd::TakeStamp => self.take_stamp(),
            Cmd::Palette { export } => {
                self.ask_file(ctx, if export { dialogs::PathPurpose::ExportPalette } else { dialogs::PathPurpose::ImportPalette })
            }
            Cmd::PaletteFromImage => self.palette_from_image(),
            Cmd::TraceDialog => self.open_trace(),
            Cmd::SelectToShape => self.shape_of_selection(),
            Cmd::SelectStroke => self.paint_along_selection(),
            Cmd::ReduceDialog { keep } => self.dialogs.reduce = self.active_doc().map(|d| reduce::ReduceDialog::new(d, keep)),
            Cmd::CancelDrag => {
                // With nothing in hand, Esc lets go of the picked shape.
                if busy {
                    self.cancel_drag();
                } else if self.tools.tool.is_vector() {
                    self.picked = None;
                }
            }
        }
    }

    /// Whether the active image has a picture to edit. A group has none
    /// but its mask; say so if that is what stands in the way.
    pub(super) fn can_edit(&mut self) -> bool {
        let Some(d) = self.active_doc() else { return true };
        if d.paintable() {
            return true;
        }
        if d.locked() {
            self.notify(LOCKED);
            return false;
        }
        self.notify(if d.active_layer().adjust.is_some() {
            "An adjustment has no paint of its own. Pick another layer, or give it a mask and paint on that to say where it works."
        } else if d.active_layer().vector.is_some() {
            "A layer of shapes: use the Vector tab's tools, or Layer ▸ Rasterise Layer to paint on it."
        } else {
            "A group has no paint of its own. Pick one of its layers, or give the group a mask and work on that."
        });
        false
    }

    /// Work an effect on the active layer right away.
    fn run_effect(&mut self, effect: Effect) {
        if !self.can_edit() {
            return;
        }
        let Some(doc) = self.active_doc_mut() else { return };
        let (id, selected) = (doc.id, doc.selection().is_some());
        if doc.apply_effect(&effect) {
            self.record(id, crate::routine::Step::Effect(effect.clone()));
            self.last_effect = Some(effect);
        } else {
            self.notify(if selected { "There is nothing on the layer where it is selected" } else { "The layer is empty" });
        }
    }

    /// An effect as it is before anything about it is set. A gradient map
    /// begins with the saved gradient in use, or one that flatters.
    fn first_of(&self, kind: EffectKind) -> Effect {
        if kind != EffectKind::GradientMap {
            return kind.start();
        }
        let in_use = self.ui.gradients.get(self.ui.gradient).filter(|_| self.tools.gradient.fade == Fade::Saved);
        match in_use.cloned().or_else(|| Stops::builtin().into_iter().find(|g| g.name == "Sunset")) {
            Some(gradient) => Effect::GradientMap(GradientMap::new(gradient, self.tools.gradient.mix)),
            None => kind.start(),
        }
    }

    /// Show the settings of an effect, with the image changing as they
    /// are moved; one without settings is simply done.
    fn open_effect(&mut self, kind: EffectKind) {
        if !kind.has_options() {
            self.run_effect(kind.start());
            return;
        }
        let effect = self.effects.get(&kind).cloned().unwrap_or_else(|| self.first_of(kind));
        if !self.can_edit() {
            return;
        }
        if let Some(d) = self.active_doc() {
            self.dialogs.effect = dialogs::EffectDialog::new(d, effect);
        }
    }

    /// Copy (or cut) the selected pixels of the active layer, for pasting
    /// here and, as an ordinary picture, in other programs.
    fn copy(&mut self, ctx: &egui::Context, cut: bool) {
        if self.copy_shapes(ctx, cut) || !self.can_edit() {
            return;
        }
        let Some(doc) = self.active_doc_mut() else { return };
        let clip = if cut { doc.cut() } else { doc.copy() };
        let Some(clip) = clip else {
            self.notify("Nothing to copy: the layer is empty there");
            return;
        };
        self.put_on_clipboard(ctx, clip, if cut { "Cut" } else { "Copied" });
    }

    fn put_on_clipboard(&mut self, ctx: &egui::Context, clip: Clip, done: &str) {
        let (w, h) = (clip.pixels.width() as usize, clip.pixels.height() as usize);
        // Other programs get the picture in sRGB, which is what they expect.
        let rgba = match clip.space.to_srgb() {
            Some(convert) => convert.layer(&clip.pixels).to_rgba8(),
            None => clip.pixels.to_rgba8(),
        };
        let image = egui::ColorImage::from_rgba_unmultiplied([w, h], &rgba);
        self.clipboard_print = fingerprint(&image);
        ctx.copy_image(image);
        self.notify(format!("{done} {w} × {h} px"));
        self.clipboard = Some(clip);
        self.copied_shapes = None;
    }

    /// Paste as a new layer: Specks' own copy at full quality if that is what
    /// the system clipboard holds (or it holds nothing we can use), else the
    /// picture another program put there.
    fn paste(&mut self, ctx: &egui::Context, may_ask: bool) {
        let delivered = self.pasted.take();
        let text = self.pasted_text.take();
        let mut drawn = None;
        if delivered.is_none() && (text.is_some() || self.copied_shapes.is_some()) {
            match self.paste_shapes(text) {
                Ok(()) => return,
                Err(clip) => drawn = clip,
            }
        }
        let ours = |image: &egui::ColorImage, own: &Clip| {
            image.resolution() == [own.pixels.width() as usize, own.pixels.height() as usize]
                && prints_match(&fingerprint(image), &self.clipboard_print)
        };
        let clip = match (&delivered, &self.clipboard) {
            _ if drawn.is_some() => drawn.take().expect("there is one"),
            (Some(image), Some(own)) if ours(image, own) => own.clone(),
            (Some(image), _) => {
                let [w, h] = image.resolution();
                if w == 0 || h == 0 {
                    return;
                }
                let rgba: Vec<u8> = image.pixels().iter().flat_map(|c| c.to_srgba_unmultiplied()).collect();
                // Not from this image: it goes in the middle.
                Clip { pixels: crate::tiles::TileLayer::from_rgba8(w as i32, h as i32, &rgba), origin: [-1, -1], space: ColorSpace::srgb() }
            }
            (None, Some(own)) => own.clone(),
            (None, None) => {
                if may_ask {
                    // The answer, if there is one, comes back as an event.
                    ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaste);
                }
                return;
            }
        };
        if self.active_doc().is_none() {
            self.new_document(clip.pixels.width(), clip.pixels.height(), None);
        }
        if let Some(doc) = self.active_doc_mut() {
            doc.paste(&clip);
            self.notify("Pasted as a new layer");
        }
    }

    fn edit_doc(&mut self, f: impl FnOnce(&mut Document)) {
        if let Some(doc) = self.active_doc_mut() {
            f(doc);
        }
    }

    /// After the canvas changed shape, re-centre every view of the document.
    fn refit_active_doc(&mut self) {
        let Some(di) = self.active_doc_index() else { return };
        let id = self.docs[di].doc.id;
        // Positions remembered in the old shape no longer mean anything.
        if self.tools.clone_source.is_some_and(|(d, _)| d == id) {
            self.tools.clone_source = None;
        }
        if self.last_stroke_end.is_some_and(|(d, _)| d == id) {
            self.last_stroke_end = None;
        }
        for v in self.views.iter_mut().filter(|v| v.doc == id) {
            v.auto_fit = true;
        }
    }

    // ----- shortcuts -----------------------------------------------------

    fn shortcuts(&mut self, ctx: &egui::Context) {
        if self.dialogs.keys.capture.is_some() || self.dialogs.steps.capture && self.dialogs.steps.open {
            self.capture_shortcut(ctx);
            return;
        }
        // Enter puts down what the transform tool holds.
        if self.transform_pending()
            && self.drag.is_none()
            && !ctx.text_edit_focused()
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Enter))
        {
            self.apply_transform();
        }
        // And it cuts to the crop tool's frame.
        if self.crop_pending()
            && self.drag.is_none()
            && !ctx.text_edit_focused()
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Enter))
        {
            self.apply_crop();
        }
        // Enter ends the path the pen is drawing, Backspace takes its last
        // node back; the arrow keys nudge a picked shape.
        if !ctx.text_edit_focused() && self.drag.is_none() {
            self.vector_keys(ctx);
            self.lasso_keys(ctx);
        }
        // What is typed goes into the text that is being written.
        let writing = self.text_typing(ctx);
        if writing {
            self.text_keys(ctx);
        }
        // A text box keeps the keyboard, but for a few commands on command
        // keys; an open menu keeps plain keys for finding its entries.
        let typing = ctx.text_edit_focused() || writing;
        let popup = self.popup_open;
        let mut fired = Vec::new();
        let mut out = Vec::new();
        ctx.input_mut(|i| {
            i.events.retain(|event| {
                let egui::Event::Key { key, pressed: true, repeat, modifiers, .. } = event else { return true };
                let pressed = Shortcut::pressed(*modifiers, *key);
                if let Some(at) = self.steps_on(pressed) {
                    if typing || popup && pressed.is_typing() {
                        return true;
                    }
                    if !*repeat {
                        out.push(Cmd::PlaySteps(at));
                    }
                    return false;
                }
                let Some(action) = self.keymap.action_for(pressed) else { return true };
                if (typing && !(action.while_typing() && !pressed.is_typing())) || (popup && pressed.is_typing()) {
                    return true;
                }
                if !*repeat || action.repeats() {
                    fired.push(action);
                }
                // The key is spent either way: it must not also reach a widget.
                false
            });
            if !typing {
                // Ctrl+C, X and V arrive as clipboard events.
                for event in &i.events {
                    match event {
                        egui::Event::Copy => out.push(Cmd::Copy),
                        egui::Event::Cut => out.push(Cmd::Cut),
                        egui::Event::Paste(text) => {
                            self.pasted_text = Some(text.clone());
                            out.push(Cmd::Pasted);
                        }
                        egui::Event::PasteImage(image) => {
                            self.pasted = Some(image.clone());
                            out.push(Cmd::Pasted);
                        }
                        _ => {}
                    }
                }
            }
        });
        self.cmds.extend(out);
        for action in fired {
            self.act(action);
        }
    }

    /// The shortcut editor is waiting for a key: the next one pressed is it.
    fn capture_shortcut(&mut self, ctx: &egui::Context) {
        let mut pressed = None;
        ctx.input_mut(|i| {
            i.events.retain(|event| match event {
                egui::Event::Key { key, pressed: down, repeat, modifiers, .. } => {
                    // Ctrl, Shift and Alt are keys too; wait for the one they are held with.
                    if *down && !*repeat && pressed.is_none() && !Shortcut::is_modifier(*key) {
                        pressed = Some(Shortcut::pressed(*modifiers, *key));
                    }
                    false
                }
                // Typed characters and clipboard requests belong to the capture too.
                egui::Event::Text(_) | egui::Event::Copy | egui::Event::Cut | egui::Event::Paste(_) | egui::Event::PasteImage(_) => false,
                _ => true,
            });
        });
        let Some(key) = pressed else { return };
        let Some((action, slot)) = self.dialogs.keys.capture.take() else { return self.steps_key(key) };
        if key == Shortcut::plain(Key::Escape) && self.keymap.owner(key) != Some(action) && slot.is_some() {
            // Escape backs out of changing a key. (To put something on
            // Escape itself, add it as a new key with +.)
            self.dialogs.keys.message = String::new();
            return;
        }
        // Recorded steps that were on it lose it.
        if key.reserved().is_none()
            && let Some(at) = self.steps_on(key)
        {
            self.routines[at].key = None;
        }
        self.dialogs.keys.message = match self.keymap.bind(action, slot, key) {
            Ok(Some(loser)) => format!("{} is now {}. It was taken from {}.", key.label(), action.name(), loser.name()),
            Ok(None) => format!("{} is now {}.", key.label(), action.name()),
            Err(why) => format!("{} {why}.", key.label()),
        };
    }

    /// Do what a key (or a menu entry) asks for.
    fn act(&mut self, action: Action) {
        // With shapes in hand, grouping is for them.
        if matches!(action, Action::LayerGroup | Action::LayerUngroup) && self.group_shapes(action == Action::LayerGroup) {
            return;
        }
        let cmd = match action {
            Action::New => Cmd::NewDialog,
            Action::Open => Cmd::Open,
            Action::Save => Cmd::Save,
            Action::SaveAs => Cmd::SaveAs,
            Action::SelectKeep => return self.open_keep(),
            Action::ComicPanels => return self.open_panels(),
            Action::PanelFolders => return self.panel_folders(),
            Action::LayerLock => return self.edit_doc(|d| d.toggle_lock()),
            Action::ExportCopy => return self.open_copy(),
            Action::ExportLayers => {
                self.dialogs.apart = self.active_doc().is_some();
                return;
            }
            Action::Wheel => {
                self.ui.wheel_asked = true;
                return;
            }
            Action::Cancel if self.ui.wheel.is_some() => {
                self.ui.wheel = None;
                return;
            }
            Action::MixingPad => {
                self.dialogs.pad.open = !self.dialogs.pad.open;
                return;
            }
            Action::ColourLines => {
                self.dialogs.colouring.open = true;
                return;
            }
            Action::SaveForPrint => {
                self.open_print();
                return;
            }
            Action::Close => Cmd::CloseActive,
            Action::CloseAll => Cmd::CloseAll,
            Action::Quit => Cmd::Quit,
            Action::Undo => Cmd::Undo,
            Action::Redo => Cmd::Redo,
            Action::Cut => Cmd::Cut,
            Action::Copy => Cmd::Copy,
            Action::CopyMerged => Cmd::CopyMerged,
            Action::Paste => Cmd::Paste,
            Action::Clear => Cmd::LayerClear,
            Action::Fill => Cmd::LayerFill,
            Action::Mend => Cmd::Mend,
            Action::Steps => {
                self.dialogs.steps.open = true;
                return;
            }
            Action::StepsRecord => return self.toggle_recording(),
            Action::StepsPlay => return self.play_steps(None),
            Action::SwapColors => Cmd::SwapColors,
            Action::DefaultColors => Cmd::DefaultColors,
            Action::CanvasSize => Cmd::CanvasSizeDialog,
            Action::ScaleImage => Cmd::ScaleImageDialog,
            Action::ColorSpace => Cmd::ColorSpaceDialog,
            Action::Crop => Cmd::Crop,
            Action::Trim => Cmd::Trim,
            Action::FlipH => Cmd::FlipH,
            Action::FlipV => Cmd::FlipV,
            Action::RotateCw => Cmd::Rotate90(true),
            Action::RotateCcw => Cmd::Rotate90(false),
            Action::Flatten => Cmd::Flatten,
            Action::LayerNew => Cmd::LayerAdd,
            Action::LayerDuplicate => Cmd::LayerDuplicate,
            Action::LayerDelete => Cmd::LayerDelete,
            Action::LayerMergeDown => Cmd::LayerMergeDown,
            Action::LayerUp => Cmd::LayerMove(1),
            Action::LayerDown => Cmd::LayerMove(-1),
            Action::LayerGroup => Cmd::LayerGroup,
            Action::LayerUngroup => Cmd::LayerUngroup,
            Action::LayerNewVector => Cmd::LayerAddVector,
            Action::LayerRasterise => Cmd::LayerRasterise,
            Action::LayerClip => Cmd::LayerClip,
            Action::LayerFlipH => Cmd::LayerTurn(Turn::Across),
            Action::LayerFlipV => Cmd::LayerTurn(Turn::Over),
            Action::LayerTurnCw => Cmd::LayerTurn(Turn::Right),
            Action::LayerTurnCcw => Cmd::LayerTurn(Turn::Left),
            Action::MaskAdd => Cmd::MaskAdd,
            Action::MaskToggle => Cmd::MaskToggle,
            Action::MaskEdit => Cmd::MaskEdit(!self.active_doc().is_some_and(|d| d.editing_mask())),
            Action::SelectAll => Cmd::SelectAll,
            Action::Deselect => Cmd::Deselect,
            Action::InvertSelection => Cmd::InvertSelection,
            Action::SelectLayer => Cmd::SelectLayer,
            Action::SelectPaint => Cmd::PaintSelection,
            Action::SelectColours => Cmd::ColoursDialog,
            Action::SelectGrow => Cmd::ReshapeDialog(reshape::ReshapeKind::Grow),
            Action::SelectShrink => Cmd::ReshapeDialog(reshape::ReshapeKind::Shrink),
            Action::SelectFeather => Cmd::ReshapeDialog(reshape::ReshapeKind::Feather),
            Action::SelectBorder => Cmd::ReshapeDialog(reshape::ReshapeKind::Border),
            Action::RepeatEffect => Cmd::RepeatEffect,
            Action::Effect(kind) => Cmd::EffectDialog(kind),
            Action::ZoomIn => Cmd::ZoomIn,
            Action::ZoomOut => Cmd::ZoomOut,
            Action::ZoomActual => Cmd::ZoomActual,
            Action::ZoomFit => Cmd::ZoomFit,
            Action::RotateViewLeft => Cmd::RotateView(-15f32.to_radians()),
            Action::RotateViewRight => Cmd::RotateView(15f32.to_radians()),
            Action::ResetRotation => Cmd::ResetRotation,
            Action::MirrorView => Cmd::MirrorView,
            Action::NewView => Cmd::NewView,
            Action::Tile => Cmd::Tile,
            Action::Cascade => Cmd::Cascade,
            Action::Maximize => Cmd::ToggleMaximize,
            Action::Cancel => Cmd::CancelDrag,
            Action::Tool(tool) => {
                // In pixel mode a tool's key gives the one that does its
                // job there; a pixel tool's own key goes into pixel mode.
                let tool = tool.in_mode(self.pixel_mode());
                self.tools.tool = tool;
                self.ui.tool_tab = tool.tab(self.ui.tool_tab);
                return;
            }
            Action::ToggleSymmetry => {
                if let Some(doc) = self.active_doc_mut() {
                    doc.symmetry.on = !doc.symmetry.on;
                    let text = if doc.symmetry.on {
                        format!("Symmetry: {}", doc.symmetry.kind.name().to_lowercase())
                    } else {
                        "Symmetry off".to_owned()
                    };
                    self.notify(text);
                }
                return;
            }
            Action::PixelMode => {
                self.set_pixel_mode(!self.pixel_mode());
                return;
            }
            Action::WrapAcross | Action::WrapDown => {
                if let Some(doc) = self.active_doc_mut() {
                    let wrap = &mut doc.wrap[(action == Action::WrapDown) as usize];
                    *wrap = !*wrap;
                }
                return;
            }
            Action::OutlineOutside => Cmd::Outline(false),
            Action::OutlineInside => Cmd::Outline(true),
            Action::BrushFromSelection => Cmd::TakeStamp,
            Action::PaletteFromImage => Cmd::PaletteFromImage,
            Action::LayerTrace => Cmd::TraceDialog,
            Action::SelectToShape => Cmd::SelectToShape,
            Action::SelectStroke => Cmd::SelectStroke,
            Action::ReduceColours => Cmd::ReduceDialog { keep: false },
            Action::Timeline => {
                self.ui.timeline = !self.ui.timeline;
                if self.ui.timeline && !self.pixel_mode() && !self.active_doc().is_some_and(|d| d.state.animated()) {
                    self.notify("The timeline shows in pixel mode, and for images that have frames");
                }
                return;
            }
            Action::OnionSkin => {
                self.ui.onion.on = !self.ui.onion.on;
                return;
            }
            Action::Play => Cmd::Frames(timeline::FrameCmd::Play),
            Action::FramePrevious => Cmd::Frames(timeline::FrameCmd::Step(-1)),
            Action::FrameNext => Cmd::Frames(timeline::FrameCmd::Step(1)),
            Action::FrameFirst => Cmd::Frames(timeline::FrameCmd::GoTo(0)),
            Action::FrameLast => Cmd::Frames(timeline::FrameCmd::GoTo(usize::MAX)),
            Action::FrameNew => Cmd::Frames(timeline::FrameCmd::New),
            Action::FrameNewEmpty => Cmd::Frames(timeline::FrameCmd::NewEmpty),
            Action::FrameDelete => Cmd::Frames(timeline::FrameCmd::Delete),
            Action::TilemapNew => Cmd::TilemapDialog(false),
            Action::TilesFromLayer => Cmd::TilemapDialog(true),
            Action::TileMirror => return self.turn_block(|b, lean| b.flipped(false, lean), false),
            Action::TileFlip => return self.turn_block(|b, lean| b.flipped(true, lean), false),
            Action::TileTurn => return self.turn_block(|b, _| b.turned(), true),
            Action::BrushSmaller | Action::BrushLarger if self.tools.tool.by_pixel() => {
                let step = if action == Action::BrushLarger { 1 } else { -1 };
                let size = &mut self.tools.pixel.size;
                *size = (*size + step).clamp(*crate::pixel::SIZES.start(), *crate::pixel::SIZES.end());
                return;
            }
            Action::BrushSmaller | Action::BrushLarger => {
                let b = self.tools.active_brush_mut();
                // Roughly 10% a press, but always at least a pixel.
                let step = (b.size * 0.1).max(1.0);
                b.size = (b.size + if action == Action::BrushLarger { step } else { -step }).round();
                b.clamp_size();
                return;
            }
            Action::PixelGrid => {
                self.ui.pixel_grid = !self.ui.pixel_grid;
                return;
            }
            Action::Rulers => {
                self.ui.rulers = !self.ui.rulers;
                self.notify(if self.ui.rulers { "Rulers shown" } else { "Rulers hidden" });
                return;
            }
            Action::RulersHold => {
                self.ui.rulers_hold = !self.ui.rulers_hold;
                self.notify(if self.ui.rulers_hold { "Keeping to the rulers" } else { "Not keeping to the rulers" });
                return;
            }
            Action::SeeGreys => {
                self.ui.seen = if self.ui.seen == Seen::Greys { Seen::Plain } else { Seen::Greys };
                return;
            }
            Action::Harmony => {
                self.dialogs.harmony.open = !self.dialogs.harmony.open;
                return;
            }
            Action::Gradients => {
                self.dialogs.gradients.open = true;
                return;
            }
            Action::ImportPalette => Cmd::Palette { export: false },
            Action::ExportPalette => Cmd::Palette { export: true },
            Action::Histogram => {
                self.dialogs.histogram.open = !self.dialogs.histogram.open;
                return;
            }
            Action::Overview => {
                self.dialogs.overview.open = !self.dialogs.overview.open;
                return;
            }
            Action::ProofColors => {
                self.toggle_proof();
                return;
            }
            Action::LayerFilters => {
                self.dialogs.filters.open = !self.dialogs.filters.open;
                return;
            }
            Action::LayerEffects => {
                self.dialogs.effects.open = !self.dialogs.effects.open;
                return;
            }
            Action::ProofSetup => {
                self.open_proof();
                return;
            }
            Action::ScreenColors => {
                self.dialogs.screen =
                    Some(dialogs::ScreenDialog::new(&self.screen_choice, &self.screen, self.system_screen.space.as_ref()));
                return;
            }
            Action::Find => {
                if !self.dialogs.any_open() {
                    self.dialogs.finder.begin();
                }
                return;
            }
            Action::Timelapse => {
                self.dialogs.timelapse.open = true;
                return;
            }
            Action::LineUp => {
                self.ui.line_up = !self.ui.line_up;
                self.notify(if self.ui.line_up { "What is moved lines up with the rest" } else { "What is moved goes freely" });
                return;
            }
            Action::TileGrid => {
                self.ui.tile_grid = !self.ui.tile_grid;
                return;
            }
            Action::About => {
                self.dialogs.about = true;
                return;
            }
            Action::CutSheet => return self.open_sheet_dialog(),
            Action::ExportAnimation => return self.open_export_dialog(),
            Action::ReferenceOpen => Cmd::ReferenceOpen,
            Action::KeepToPalette => Cmd::ReduceDialog { keep: true },
            Action::ImportFrames => Cmd::ImportFrames,
            Action::ImportSound => Cmd::ImportSound,
            Action::ExportTiled => Cmd::Export(dialogs::ExportKind::Tiled),
            Action::TogglePanels => {
                self.ui.show_panels = !self.ui.show_panels;
                return;
            }
            Action::Shortcuts => {
                self.dialogs.shortcuts = true;
                return;
            }
            Action::Interface => {
                self.dialogs.interface = true;
                return;
            }
            Action::FileNames => {
                self.dialogs.names = Some(dialogs::NamesDialog::new(&self.name_pattern));
                return;
            }
            Action::TabletSettings => {
                self.dialogs.tablet = true;
                return;
            }
        };
        self.cmds.push(cmd);
    }

    // ----- frame ---------------------------------------------------------

    fn handle_close_request(&mut self, ctx: &egui::Context) {
        if ctx.input(|i| i.viewport().close_requested()) && !self.allow_quit {
            // Hold the window open until unsaved work has been dealt with.
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            if self.pending_close.is_none() {
                self.cmds.push(Cmd::Quit);
            }
        }
    }

    /// Note the main window's size and place, to open the same way next time.
    fn watch_window(&mut self, ctx: &egui::Context) {
        let (inner, outer, maximized, elsewhere) = ctx.input(|i| {
            let v = i.viewport();
            (v.inner_rect, v.outer_rect, v.maximized.unwrap_or(false), v.minimized == Some(true) || v.fullscreen == Some(true))
        });
        if elsewhere {
            return;
        }
        self.window.maximized = maximized;
        // What is kept is for when nothing is enlarged yet.
        let zoom = ctx.zoom_factor();
        // The size to come back to is the one from before maximising, and the
        // frame on which the state flips may report either.
        if !maximized && self.window_settled {
            if let Some(r) = inner.filter(|r| r.width() >= 1.0 && r.height() >= 1.0) {
                self.window.size = [(r.width() * zoom).round(), (r.height() * zoom).round()];
            }
            if let Some(r) = outer {
                self.window.position = Some([(r.min.x * zoom).round(), (r.min.y * zoom).round()]);
            }
        }
        self.window_settled = !maximized;
        if let Some(vi) = self.active_view_index() {
            self.ui.maximize_images = self.views[vi].maximized;
        }
    }

    fn window_title(&self) -> String {
        match self.active_doc() {
            Some(d) => format!("{}{} – Specks", d.name, if d.is_modified() { "*" } else { "" }),
            None => "Specks".to_owned(),
        }
    }
}

impl eframe::App for App {
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        // Files dropped on the window open as documents.
        if !raw_input.dropped_files.is_empty() {
            let paths: Vec<PathBuf> =
                raw_input.dropped_files.drain(..).map(|f| f.path().to_path_buf()).filter(|p| !p.as_os_str().is_empty()).collect();
            if !paths.is_empty() {
                self.cmds.push(Cmd::OpenPaths(paths));
            }
        }
        self.text_tab(ctx, raw_input);
        self.tablet.pump(ctx, raw_input);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        // egui may lay a frame out twice; input belongs to the first pass only.
        if ctx.current_pass_index() == 0 {
            self.frame += 1;
            self.follow_taps(&ctx);
            self.watch_screen(&ctx, frame);
        }
        self.tablet.keep_polling(&ctx);
        self.now = ctx.input(|i| i.time);
        self.fine = ctx.pixels_per_point();
        crate::brush::sheet::Sheet::warm(self.tools.active_brush());
        // Wet paint goes on drying, except under a stroke, which sees to
        // that. Tools other than brushes have it dry at once.
        let wet = self.tools.tool.leaves_wet();
        for d in &mut self.docs {
            if !wet {
                d.doc.dry_paint();
            }
            if let Some(wait) = d.doc.dry_on(self.now) {
                ctx.request_repaint_after(std::time::Duration::from_secs_f32(wait));
            }
        }
        self.lining.get_mut().free = ctx.input(|i| i.modifiers.command || i.modifiers.ctrl);
        if self.drag.is_none() {
            self.lining.get_mut().end();
        }
        if self.checker.is_none() {
            self.checker = Some(crate::view::checker_texture(&ctx));
            self.ants = Some(crate::view::ants_texture(&ctx));
        }
        if self.notice.as_ref().is_some_and(|(_, until)| *until < self.now) {
            self.notice = None;
        }

        // Pen samples wait here until a stroke takes them; stale ones go.
        if self.tablet.pen_in_use(self.now) {
            self.pen_backlog.extend(self.tablet.frame_samples.iter().copied());
        }
        let now = self.now;
        self.pen_backlog.retain(|s| now - s.time < 0.3);

        // Buttons and sliders must not keep keyboard focus: Space pans and
        // single letters pick tools, and a focused button would react to them.
        if let Some(id) = ctx.memory(|m| m.focused())
            && !ctx.text_edit_focused()
        {
            ctx.memory_mut(|m| m.surrender_focus(id));
        }

        self.poll_file_results();
        self.poll_writer();
        self.show_interface(&ctx);
        self.watch_window(&ctx);
        self.handle_close_request(&ctx);
        self.transform_guard();
        self.text_guard();
        self.vector_guard();
        self.lasso_guard();
        self.follow_picker_space();
        // Dialogs own the keyboard while they are up.
        if !self.dialogs.any_open() && self.pending_close.is_none() {
            self.shortcuts(&ctx);
        }

        self.play(&ctx);
        self.rest_player();
        self.menu_bar(ui);
        if self.ui.show_panels {
            self.tool_options(ui);
            self.status_bar(ui);
            self.left_panel(ui);
            self.right_panel(ui);
            self.timeline_panel(ui);
        }
        let area = egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(interface::around(&self.interface, ui.visuals())[0]))
            .show(ui, |ui| {
                let rect = ui.max_rect();
                if self.views.is_empty() {
                    ui.centered_and_justified(|ui| {
                        ui.label(egui::RichText::new("Ctrl+N for a new image · Ctrl+O to open one · or drop files here").weak().size(16.0));
                    });
                }
                rect
            })
            .inner;
        self.mdi_rect = area;
        // The panels may have changed the tool, the layer or the numbers.
        self.transform_guard();
        self.text_guard();
        self.vector_guard();
        self.lasso_guard();
        for entry in &mut self.docs {
            entry.doc.tile_editing = self.tools.tile_editing;
        }
        self.show_views(&ctx, area);
        self.reference_windows(&ctx);
        self.show_dialogs(&ctx);
        if std::mem::take(&mut self.ui.wheel_asked) | std::mem::take(&mut self.tablet.wheel_asked) {
            self.toggle_wheel(&ctx);
        }
        self.wheel(&ctx);
        self.run_commands(&ctx);

        // Anything changed outside a canvas (commands, panels) still has to
        // reach the display caches; closed windows have to go.
        let frame = self.frame;
        for entry in &mut self.docs {
            if entry.sync() {
                ctx.request_repaint();
            }
            if frame.is_multiple_of(64) {
                entry.proj.evict(frame);
            }
        }
        self.make_thumbnails(&ctx);
        self.keep_copies(&ctx);
        self.film(&ctx);
        self.store_settings(Some(&ctx));
        self.popup_open = ctx.any_popup_open();
        // Viewport commands cause a repaint, so only send real changes.
        let title = self.window_title();
        if title != self.last_title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.last_title = title;
        }
        if self.allow_quit {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        // The pen back-end borrows the display connection: let go of it
        // before the window is torn down.
        self.tablet.shutdown();
        self.store_settings(None);
        self.keep_pad();
        self.finish_writing();
    }
}
