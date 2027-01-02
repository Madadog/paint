//! Keyboard shortcuts: what can be bound to a key, the keys things start
//! out on, and the changes the user has made.
//!
//! Only the differences from the defaults are remembered, so a later
//! version that adds a command or changes a default does not find an old
//! settings file in its way.

use crate::filters::EffectKind;
use crate::tools::Tool;
use eframe::egui::{Key, Modifiers};
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::rc::Rc;
use std::str::FromStr;

/// A key with the modifiers held alongside it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Shortcut {
    /// Ctrl, or ⌘ on a Mac.
    pub command: bool,
    pub shift: bool,
    pub alt: bool,
    pub key: Key,
}

impl Shortcut {
    pub const fn plain(key: Key) -> Self {
        Self { command: false, shift: false, alt: false, key }
    }

    pub const fn cmd(key: Key) -> Self {
        Self { command: true, shift: false, alt: false, key }
    }

    pub const fn cmd_shift(key: Key) -> Self {
        Self { command: true, shift: true, alt: false, key }
    }

    pub const fn shift(key: Key) -> Self {
        Self { command: false, shift: true, alt: false, key }
    }

    pub fn pressed(modifiers: Modifiers, key: Key) -> Self {
        Self { command: modifiers.command, shift: modifiers.shift, alt: modifiers.alt, key }
    }

    /// A key on its own or with Shift: what a text box or an open menu
    /// takes as typing rather than as a command.
    pub fn is_typing(self) -> bool {
        !self.command && !self.alt
    }

    /// Shift, Ctrl and the like arrive as keys in their own right; they
    /// are never the key of a shortcut.
    pub fn is_modifier(key: Key) -> bool {
        use Key::*;
        matches!(key, ShiftLeft | ShiftRight | ControlLeft | ControlRight | AltLeft | AltRight | SuperLeft | SuperRight)
    }

    /// Why this combination cannot be given to anything, if it cannot.
    pub fn reserved(self) -> Option<&'static str> {
        if Self::is_modifier(self.key) {
            return Some("is a modifier: hold it with another key");
        }
        let clipboard = self.command && !self.shift && !self.alt && matches!(self.key, Key::C | Key::X | Key::V);
        if clipboard || matches!(self.key, Key::Copy | Key::Cut | Key::Paste) {
            Some("belongs to the clipboard: the system turns it into cut, copy or paste before Specks sees the key")
        } else if self.is_typing() && self.key == Key::Space {
            Some("is held down to pan, zoom and rotate the view")
        } else {
            None
        }
    }

    /// As shown in menus: with the platform's name for the command key and
    /// the key's symbol where it has one.
    pub fn label(self) -> String {
        let mut out = String::new();
        if self.command {
            out.push_str(if cfg!(target_os = "macos") { "Cmd+" } else { "Ctrl+" });
        }
        if self.alt {
            out.push_str(if cfg!(target_os = "macos") { "Option+" } else { "Alt+" });
        }
        if self.shift {
            out.push_str("Shift+");
        }
        out.push_str(match self.key {
            Key::Delete => "Del",
            Key::Escape => "Esc",
            key => key.symbol_or_name(),
        });
        out
    }
}

/// The form kept in the settings file: `Ctrl+Shift+S`, the same on every
/// platform, with keys by name.
impl fmt::Display for Shortcut {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (held, name) in [(self.command, "Ctrl+"), (self.alt, "Alt+"), (self.shift, "Shift+")] {
            if held {
                f.write_str(name)?;
            }
        }
        f.write_str(self.key.name())
    }
}

impl FromStr for Shortcut {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, ()> {
        let mut parts: Vec<&str> = s.split('+').map(str::trim).collect();
        let key = Key::from_name(parts.pop().ok_or(())?).ok_or(())?;
        let mut out = Shortcut::plain(key);
        for part in parts {
            match part.to_ascii_lowercase().as_str() {
                "ctrl" | "cmd" | "command" | "control" => out.command = true,
                "shift" => out.shift = true,
                "alt" | "option" => out.alt = true,
                _ => return Err(()),
            }
        }
        Ok(out)
    }
}

/// Something a key can be made to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Action {
    New,
    Open,
    Save,
    SaveAs,
    /// In the inks of a press.
    SaveForPrint,
    ExportCopy,
    ExportLayers,
    Timelapse,
    Close,
    CloseAll,
    Quit,
    Undo,
    Redo,
    Cut,
    Copy,
    CopyMerged,
    Paste,
    Clear,
    Fill,
    Mend,
    Steps,
    StepsRecord,
    StepsPlay,
    SwapColors,
    DefaultColors,
    Shortcuts,
    TabletSettings,
    FileNames,
    Interface,
    Find,
    CanvasSize,
    ScaleImage,
    ColorSpace,
    Crop,
    Trim,
    FlipH,
    FlipV,
    RotateCw,
    RotateCcw,
    Flatten,
    ColourLines,
    ComicPanels,
    PanelFolders,
    MixingPad,
    Wheel,
    LayerNew,
    LayerDuplicate,
    LayerDelete,
    LayerMergeDown,
    LayerUp,
    LayerDown,
    LayerGroup,
    LayerUngroup,
    LayerNewVector,
    LayerRasterise,
    LayerTrace,
    LayerClip,
    LayerFlipH,
    LayerFlipV,
    LayerTurnCw,
    LayerTurnCcw,
    LayerLock,
    LayerEffects,
    LayerFilters,
    MaskAdd,
    MaskToggle,
    MaskEdit,
    SelectAll,
    Deselect,
    InvertSelection,
    SelectLayer,
    SelectPaint,
    SelectColours,
    SelectToShape,
    SelectStroke,
    SelectGrow,
    SelectShrink,
    SelectFeather,
    SelectBorder,
    SelectKeep,
    RepeatEffect,
    Effect(EffectKind),
    ZoomIn,
    ZoomOut,
    ZoomActual,
    ZoomFit,
    RotateViewLeft,
    RotateViewRight,
    ResetRotation,
    MirrorView,
    PixelGrid,
    TileGrid,
    /// Show the rulers, and have tools keep to them.
    Rulers,
    RulersHold,
    LineUp,
    ScreenColors,
    SeeGreys,
    Overview,
    Histogram,
    Gradients,
    ImportPalette,
    ExportPalette,
    Harmony,
    ProofColors,
    ProofSetup,
    ReferenceOpen,
    TogglePanels,
    NewView,
    Tile,
    Cascade,
    Maximize,
    PixelMode,
    WrapAcross,
    WrapDown,
    OutlineOutside,
    OutlineInside,
    BrushFromSelection,
    PaletteFromImage,
    ReduceColours,
    KeepToPalette,
    Timeline,
    OnionSkin,
    Play,
    FramePrevious,
    FrameNext,
    FrameFirst,
    FrameLast,
    FrameNew,
    FrameNewEmpty,
    FrameDelete,
    CutSheet,
    ImportFrames,
    ImportSound,
    ExportAnimation,
    TilemapNew,
    TilesFromLayer,
    ExportTiled,
    TileMirror,
    TileFlip,
    TileTurn,
    Tool(Tool),
    BrushSmaller,
    BrushLarger,
    ToggleSymmetry,
    About,
    Cancel,
}

/// The headings actions are listed under, in order.
pub const GROUPS: [&str; 14] =
    ["File", "Edit", "Image", "Layer", "Select", "Filter", "View", "Window", "Pixel", "Animation", "Tiles", "Tools", "Brush", "Other"];

impl Action {
    /// Every action, in the order the shortcut editor lists them.
    pub fn all() -> Vec<Action> {
        use Action::*;
        let mut out = vec![
            New,
            Open,
            Save,
            SaveAs,
            SaveForPrint,
            ExportCopy,
            ExportLayers,
            Timelapse,
            Close,
            CloseAll,
            Quit,
            Undo,
            Redo,
            Cut,
            Copy,
            CopyMerged,
            Paste,
            Clear,
            Fill,
            Mend,
            Steps,
            StepsRecord,
            StepsPlay,
            SwapColors,
            DefaultColors,
            Shortcuts,
            TabletSettings,
            FileNames,
            Interface,
            Find,
            CanvasSize,
            ScaleImage,
            ColorSpace,
            Crop,
            Trim,
            FlipH,
            FlipV,
            RotateCw,
            RotateCcw,
            Flatten,
            ColourLines,
            ComicPanels,
            PanelFolders,
            MixingPad,
            Wheel,
            LayerNew,
            LayerDuplicate,
            LayerDelete,
            LayerMergeDown,
            LayerUp,
            LayerDown,
            LayerGroup,
            LayerUngroup,
            LayerNewVector,
            LayerRasterise,
            LayerTrace,
            LayerClip,
            LayerFlipH,
            LayerFlipV,
            LayerTurnCw,
            LayerTurnCcw,
            LayerLock,
            LayerEffects,
            LayerFilters,
            MaskAdd,
            MaskToggle,
            MaskEdit,
            SelectAll,
            Deselect,
            InvertSelection,
            SelectLayer,
            SelectPaint,
            SelectColours,
            SelectToShape,
            SelectStroke,
            SelectGrow,
            SelectShrink,
            SelectFeather,
            SelectBorder,
            SelectKeep,
            RepeatEffect,
        ];
        out.extend(EffectKind::ALL.map(Effect));
        out.extend([
            ZoomIn,
            ZoomOut,
            ZoomActual,
            ZoomFit,
            RotateViewLeft,
            RotateViewRight,
            ResetRotation,
            MirrorView,
            PixelGrid,
            TileGrid,
            Rulers,
            RulersHold,
            LineUp,
            ScreenColors,
            SeeGreys,
            Overview,
            Histogram,
            Gradients,
            ImportPalette,
            ExportPalette,
            Harmony,
            ProofColors,
            ProofSetup,
            ReferenceOpen,
            TogglePanels,
            NewView,
            Tile,
            Cascade,
            Maximize,
            PixelMode,
            WrapAcross,
            WrapDown,
            OutlineOutside,
            OutlineInside,
            BrushFromSelection,
            PaletteFromImage,
            ReduceColours,
            KeepToPalette,
            Timeline,
            OnionSkin,
            Play,
            FramePrevious,
            FrameNext,
            FrameFirst,
            FrameLast,
            FrameNew,
            FrameNewEmpty,
            FrameDelete,
            CutSheet,
            ImportFrames,
            ImportSound,
            ExportAnimation,
            TilemapNew,
            TilesFromLayer,
            ExportTiled,
            TileMirror,
            TileFlip,
            TileTurn,
        ]);
        out.extend(crate::tools::Tool::ALL.map(Tool));
        out.extend([BrushSmaller, BrushLarger, ToggleSymmetry, About, Cancel]);
        out
    }

    /// The name in the settings file. These must never change.
    pub fn id(self) -> &'static str {
        use Action::*;
        match self {
            New => "file.new",
            Open => "file.open",
            Save => "file.save",
            SaveAs => "file.save_as",
            SaveForPrint => "file.save_for_print",
            ExportCopy => "file.export_copy",
            ExportLayers => "file.export_layers",
            Timelapse => "file.timelapse",
            Close => "file.close",
            CloseAll => "file.close_all",
            Quit => "file.quit",
            Undo => "edit.undo",
            Redo => "edit.redo",
            Cut => "edit.cut",
            Copy => "edit.copy",
            CopyMerged => "edit.copy_merged",
            Paste => "edit.paste",
            Clear => "edit.clear",
            Fill => "edit.fill",
            Mend => "edit.fill_from_around",
            Steps => "edit.steps",
            StepsRecord => "edit.steps_record",
            StepsPlay => "edit.steps_play",
            SwapColors => "edit.swap_colours",
            DefaultColors => "edit.default_colours",
            Shortcuts => "edit.shortcuts",
            TabletSettings => "edit.tablet",
            FileNames => "edit.file_names",
            Interface => "edit.interface",
            Find => "edit.find",
            CanvasSize => "image.canvas_size",
            ScaleImage => "image.scale",
            ColorSpace => "image.color_space",
            Crop => "image.crop",
            Trim => "image.trim",
            FlipH => "image.flip_horizontal",
            FlipV => "image.flip_vertical",
            RotateCw => "image.rotate_clockwise",
            RotateCcw => "image.rotate_anticlockwise",
            Flatten => "image.flatten",
            ColourLines => "layer.colour_line_art",
            ComicPanels => "layer.comic_panels",
            PanelFolders => "layer.panel_folders",
            MixingPad => "window.mixing_pad",
            Wheel => "window.wheel",
            LayerNew => "layer.new",
            LayerDuplicate => "layer.duplicate",
            LayerDelete => "layer.delete",
            LayerMergeDown => "layer.merge_down",
            LayerUp => "layer.up",
            LayerDown => "layer.down",
            LayerGroup => "layer.group",
            LayerUngroup => "layer.ungroup",
            LayerNewVector => "layer.new_vector",
            LayerRasterise => "layer.rasterise",
            LayerClip => "layer.clip",
            LayerFlipH => "layer.flip_horizontal",
            LayerFlipV => "layer.flip_vertical",
            LayerTurnCw => "layer.turn_clockwise",
            LayerTurnCcw => "layer.turn_anticlockwise",
            LayerLock => "layer.lock",
            LayerEffects => "layer.effects",
            LayerFilters => "layer.filters",
            MaskAdd => "layer.mask_add",
            MaskToggle => "layer.mask_toggle",
            MaskEdit => "layer.mask_edit",
            SelectAll => "select.all",
            Deselect => "select.none",
            InvertSelection => "select.invert",
            SelectLayer => "select.layer",
            SelectPaint => "select.paint",
            SelectColours => "select.colours",
            SelectToShape => "select.to_shape",
            SelectStroke => "select.stroke",
            LayerTrace => "layer.trace",
            SelectGrow => "select.grow",
            SelectShrink => "select.shrink",
            SelectFeather => "select.feather",
            SelectBorder => "select.border",
            SelectKeep => "select.keep",
            RepeatEffect => "filter.repeat",
            Effect(kind) => match kind {
                EffectKind::BrightnessContrast => "filter.brightness_contrast",
                EffectKind::HueSaturation => "filter.hue_saturation",
                EffectKind::Levels => "filter.levels",
                EffectKind::Curves => "filter.curves",
                EffectKind::GradientMap => "filter.gradient_map",
                EffectKind::Balance => "filter.colour_balance",
                EffectKind::Inks => "filter.selective_colour",
                EffectKind::Mixer => "filter.channel_mixer",
                EffectKind::Exposure => "filter.exposure",
                EffectKind::Vibrance => "filter.vibrance",
                EffectKind::Greys => "filter.black_and_white",
                EffectKind::Glass => "filter.photo_filter",
                EffectKind::Invert => "filter.invert",
                EffectKind::Desaturate => "filter.desaturate",
                EffectKind::Posterize => "filter.posterise",
                EffectKind::Threshold => "filter.threshold",
                EffectKind::Likeness => "filter.colours_of_another",
                EffectKind::Screentone => "filter.screentone",
                EffectKind::Blur => "filter.blur",
                EffectKind::Sharpen => "filter.sharpen",
                EffectKind::Pixelate => "filter.pixelate",
                EffectKind::Noise => "filter.noise",
                EffectKind::MotionBlur => "filter.motion_blur",
                EffectKind::RadialBlur => "filter.radial_blur",
                EffectKind::LensBlur => "filter.lens_blur",
                EffectKind::HighPass => "filter.high_pass",
                EffectKind::Median => "filter.median",
                EffectKind::Calm => "filter.take_out_noise",
                EffectKind::Scan => "filter.clean_scan",
                EffectKind::Offset => "filter.offset",
                EffectKind::Clouds => "filter.clouds",
            },
            ZoomIn => "view.zoom_in",
            ZoomOut => "view.zoom_out",
            ZoomActual => "view.actual_pixels",
            ZoomFit => "view.fit",
            RotateViewLeft => "view.rotate_left",
            RotateViewRight => "view.rotate_right",
            ResetRotation => "view.reset_rotation",
            MirrorView => "view.mirror",
            PixelGrid => "view.pixel_grid",
            TileGrid => "view.tile_grid",
            Rulers => "view.rulers",
            RulersHold => "view.keep_to_rulers",
            LineUp => "view.line_up",
            ScreenColors => "view.screen_colours",
            SeeGreys => "view.in_greys",
            Overview => "window.overview",
            Histogram => "window.histogram",
            Gradients => "window.gradients",
            ImportPalette => "palette.import",
            ExportPalette => "palette.export",
            Harmony => "window.colours_together",
            ProofColors => "view.proof_colours",
            ProofSetup => "view.proof_setup",
            ReferenceOpen => "view.reference_open",
            TogglePanels => "view.panels",
            PixelMode => "pixel.mode",
            WrapAcross => "pixel.wrap_across",
            WrapDown => "pixel.wrap_down",
            OutlineOutside => "pixel.outline_outside",
            OutlineInside => "pixel.outline_inside",
            BrushFromSelection => "pixel.brush_from_selection",
            PaletteFromImage => "pixel.palette_from_image",
            ReduceColours => "pixel.reduce",
            KeepToPalette => "pixel.keep_to_palette",
            Timeline => "animation.timeline",
            OnionSkin => "animation.onion_skin",
            Play => "animation.play",
            FramePrevious => "animation.previous",
            FrameNext => "animation.next",
            FrameFirst => "animation.first",
            FrameLast => "animation.last",
            FrameNew => "animation.new_frame",
            FrameNewEmpty => "animation.new_empty_frame",
            FrameDelete => "animation.delete_frame",
            CutSheet => "animation.cut_sheet",
            ImportFrames => "animation.import_frames",
            ImportSound => "animation.import_sound",
            ExportAnimation => "animation.export",
            TilemapNew => "tiles.new_tilemap",
            TilesFromLayer => "tiles.from_layer",
            ExportTiled => "tiles.export_tiled",
            TileMirror => "tiles.mirror",
            TileFlip => "tiles.flip",
            TileTurn => "tiles.turn",
            NewView => "window.new_view",
            Tile => "window.tile",
            Cascade => "window.cascade",
            Maximize => "window.maximise",
            Tool(t) => match t {
                crate::tools::Tool::Brush => "tool.brush",
                crate::tools::Tool::Eraser => "tool.eraser",
                crate::tools::Tool::Eyedropper => "tool.colour_picker",
                crate::tools::Tool::Fill => "tool.fill",
                crate::tools::Tool::Line => "tool.line",
                crate::tools::Tool::Rectangle => "tool.rectangle",
                crate::tools::Tool::Ellipse => "tool.ellipse",
                crate::tools::Tool::Move => "tool.move",
                crate::tools::Tool::Gradient => "tool.gradient",
                crate::tools::Tool::Transform => "tool.transform",
                crate::tools::Tool::SelectRect => "tool.select_box",
                crate::tools::Tool::SelectEllipse => "tool.select_oval",
                crate::tools::Tool::Lasso => "tool.lasso",
                crate::tools::Tool::Wand => "tool.magic_wand",
                crate::tools::Tool::Text => "tool.text",
                crate::tools::Tool::Pan => "tool.pan",
                crate::tools::Tool::Arrange => "tool.arrange",
                crate::tools::Tool::Nodes => "tool.nodes",
                crate::tools::Tool::Pen => "tool.pen",
                crate::tools::Tool::ShapeBox => "tool.shape_box",
                crate::tools::Tool::ShapeOval => "tool.shape_oval",
                crate::tools::Tool::ShapeStar => "tool.shape_star",
                crate::tools::Tool::Divide => "tool.divide",
                crate::tools::Tool::Pencil => "tool.pencil",
                crate::tools::Tool::PixelEraser => "tool.pixel_eraser",
                crate::tools::Tool::PixelFill => "tool.pixel_fill",
                crate::tools::Tool::PixelLine => "tool.pixel_line",
                crate::tools::Tool::PixelBox => "tool.pixel_box",
                crate::tools::Tool::PixelOval => "tool.pixel_oval",
                crate::tools::Tool::Dither => "tool.dither",
                crate::tools::Tool::Shade => "tool.shade",
                crate::tools::Tool::Recolour => "tool.recolour",
                crate::tools::Tool::Tiles => "tool.tiles",
                crate::tools::Tool::Rulers => "tool.rulers",
                crate::tools::Tool::Crop => "tool.crop",
            },
            BrushSmaller => "brush.smaller",
            BrushLarger => "brush.larger",
            ToggleSymmetry => "brush.symmetry",
            About => "help.about",
            Cancel => "other.cancel",
        }
    }

    pub fn name(self) -> &'static str {
        use Action::*;
        match self {
            New => "New image",
            Open => "Open",
            Save => "Save",
            SaveAs => "Save as",
            SaveForPrint => "Save for print",
            ExportCopy => "Export a copy",
            ExportLayers => "Export each layer",
            Timelapse => "Time-lapse of the painting",
            Close => "Close",
            CloseAll => "Close all",
            Quit => "Quit",
            Undo => "Undo",
            Redo => "Redo",
            Cut => "Cut",
            Copy => "Copy",
            CopyMerged => "Copy what is seen",
            Paste => "Paste as a new layer",
            Clear => "Clear the selection or layer",
            Fill => "Fill with the foreground colour",
            Mend => "Fill from what is around it",
            Steps => "Recorded steps",
            StepsRecord => "Record steps, or stop",
            StepsPlay => "Play the recorded steps",
            SwapColors => "Swap foreground and background",
            DefaultColors => "Black and white",
            Shortcuts => "Keyboard shortcuts",
            TabletSettings => "Tablet settings",
            FileNames => "Names of new images",
            Interface => "Interface: light or dark, and its size",
            Find => "Find a command",
            CanvasSize => "Canvas size",
            ScaleImage => "Scale image",
            ColorSpace => "Colour space",
            Crop => "Crop to the selection",
            Trim => "Trim to content",
            FlipH => "Flip horizontally",
            FlipV => "Flip vertically",
            RotateCw => "Rotate 90° clockwise",
            RotateCcw => "Rotate 90° anticlockwise",
            Flatten => "Flatten the image",
            ColourLines => "Colour line art",
            ComicPanels => "Comic panels",
            PanelFolders => "Folders for panels",
            MixingPad => "Show the mixing pad",
            Wheel => "Brushes and colours at the pointer",
            LayerNew => "New layer",
            LayerDuplicate => "Duplicate layer",
            LayerDelete => "Delete layer",
            LayerMergeDown => "Merge down",
            LayerUp => "Move layer up",
            LayerDown => "Move layer down",
            LayerGroup => "Group the layer",
            LayerUngroup => "Ungroup",
            LayerNewVector => "New layer of shapes",
            LayerRasterise => "Make paint of the layer's shapes",
            LayerClip => "Clip to the layer below",
            LayerFlipH => "Flip the layer horizontally",
            LayerFlipV => "Flip the layer vertically",
            LayerTurnCw => "Turn the layer 90° clockwise",
            LayerTurnCcw => "Turn the layer 90° anticlockwise",
            LayerLock => "Lock or unlock the layer",
            LayerEffects => "Layer effects",
            LayerFilters => "Filters on the layer",
            MaskAdd => "Add a mask",
            MaskToggle => "Mask on or off",
            MaskEdit => "Paint on the mask or on the layer",
            SelectAll => "Select all",
            Deselect => "Deselect",
            InvertSelection => "Invert the selection",
            SelectLayer => "Select the layer's contents",
            SelectPaint => "Paint the selection",
            SelectColours => "Select by colour",
            SelectToShape => "Make a shape of the selection",
            SelectStroke => "Paint along the selection's edge",
            LayerTrace => "Make shapes of the layer",
            SelectGrow => "Grow the selection",
            SelectShrink => "Shrink the selection",
            SelectFeather => "Feather the selection",
            SelectBorder => "Border the selection",
            SelectKeep => "Keep the selection by name",
            RepeatEffect => "Repeat the last filter",
            Effect(kind) => kind.name(),
            ZoomIn => "Zoom in",
            ZoomOut => "Zoom out",
            ZoomActual => "Actual pixels",
            ZoomFit => "Fit in window",
            RotateViewLeft => "Rotate the view anticlockwise",
            RotateViewRight => "Rotate the view clockwise",
            ResetRotation => "Reset the view's rotation",
            MirrorView => "Mirror the view",
            PixelGrid => "Pixel grid when zoomed in",
            TileGrid => "Tile grid on tilemap layers",
            Rulers => "Rulers",
            RulersHold => "Keep to the rulers",
            LineUp => "Line up what is moved",
            ScreenColors => "Screen colours",
            SeeGreys => "See images in greys",
            Overview => "Overview of the image",
            Histogram => "Histogram of the image",
            Gradients => "Saved gradients: make, import and export them",
            ImportPalette => "Import a palette from a file",
            ExportPalette => "Export the palette to a file",
            Harmony => "Colours that go together",
            ProofColors => "Proof colours on or off",
            ProofSetup => "Proof setup",
            ReferenceOpen => "Open a reference image",
            TogglePanels => "Hide or show the panels",
            PixelMode => "Pixel mode on or off",
            WrapAcross => "Repeat the canvas across",
            WrapDown => "Repeat the canvas down",
            OutlineOutside => "Outline round the layer's contents",
            OutlineInside => "Outline on the layer's outermost pixels",
            BrushFromSelection => "Pencil tip from the selection",
            PaletteFromImage => "Palette from the image's colours",
            ReduceColours => "Reduce colours",
            KeepToPalette => "Keep the image to a palette",
            Timeline => "Hide or show the timeline",
            OnionSkin => "Onion skin on or off",
            Play => "Play or stop",
            FramePrevious => "Previous frame",
            FrameNext => "Next frame",
            FrameFirst => "First frame",
            FrameLast => "Last frame",
            FrameNew => "New frame",
            FrameNewEmpty => "New empty frame",
            FrameDelete => "Delete frame",
            CutSheet => "Cut a sheet into frames",
            ImportFrames => "Add images as frames",
            ImportSound => "Add sound",
            ExportAnimation => "Export animation",
            TilemapNew => "New tilemap layer",
            TilesFromLayer => "Make a tilemap of the layer",
            ExportTiled => "Export tilemap for Tiled",
            TileMirror => "Mirror the tiles in hand",
            TileFlip => "Turn the tiles in hand upside down",
            TileTurn => "Turn the tiles in hand clockwise",
            NewView => "New view of this image",
            Tile => "Tile the windows",
            Cascade => "Cascade the windows",
            Maximize => "Maximise or restore the window",
            Tool(t) => t.name(),
            BrushSmaller => "Smaller brush",
            BrushLarger => "Larger brush",
            ToggleSymmetry => "Symmetry on or off",
            About => "About Specks",
            Cancel => "Abandon the stroke in progress",
        }
    }

    pub fn group(self) -> &'static str {
        match self.id().split('.').next().unwrap_or("") {
            "file" => "File",
            "edit" => "Edit",
            "image" => "Image",
            "layer" => "Layer",
            "select" => "Select",
            "filter" => "Filter",
            "view" => "View",
            "window" => "Window",
            "pixel" => "Pixel",
            "animation" => "Animation",
            "tiles" => "Tiles",
            "tool" => "Tools",
            "brush" => "Brush",
            _ => "Other",
        }
    }

    /// The keys the action is on until the user says otherwise.
    pub fn defaults(self) -> Vec<Shortcut> {
        use Action::*;
        let (plain, cmd, cmd_shift) = (Shortcut::plain, Shortcut::cmd, Shortcut::cmd_shift);
        match self {
            New => vec![cmd(Key::N)],
            Open => vec![cmd(Key::O)],
            Save => vec![cmd(Key::S)],
            SaveAs => vec![cmd_shift(Key::S)],
            ExportCopy => vec![cmd_shift(Key::E)],
            Close => vec![cmd(Key::W)],
            Quit => vec![cmd(Key::Q)],
            Undo => vec![cmd(Key::Z)],
            Redo => vec![cmd_shift(Key::Z), cmd(Key::Y)],
            Cut => vec![cmd(Key::X)],
            Copy => vec![cmd(Key::C)],
            CopyMerged => vec![cmd_shift(Key::C)],
            Paste => vec![cmd(Key::V)],
            Clear => vec![plain(Key::Delete)],
            Fill => vec![Shortcut::shift(Key::Backspace)],
            Mend => vec![cmd_shift(Key::Backspace)],
            SwapColors => vec![plain(Key::X)],
            DefaultColors => vec![plain(Key::D)],
            LayerNew => vec![cmd_shift(Key::N)],
            LayerDuplicate => vec![cmd(Key::J)],
            LayerMergeDown => vec![cmd(Key::E)],
            LayerGroup => vec![cmd(Key::G)],
            LayerUngroup => vec![cmd_shift(Key::G)],
            MaskEdit => vec![cmd(Key::Backslash)],
            SelectAll => vec![cmd(Key::A)],
            Deselect => vec![cmd(Key::D), cmd_shift(Key::A)],
            InvertSelection => vec![cmd(Key::I)],
            SelectPaint => vec![Shortcut::shift(Key::Q)],
            Wheel => vec![Shortcut::shift(Key::W)],
            RepeatEffect => vec![cmd(Key::F)],
            Effect(EffectKind::HueSaturation) => vec![cmd(Key::U)],
            Effect(EffectKind::Levels) => vec![cmd(Key::L)],
            Effect(EffectKind::Curves) => vec![cmd(Key::M)],
            Effect(EffectKind::Invert) => vec![cmd_shift(Key::I)],
            ZoomIn => vec![plain(Key::Plus), plain(Key::Equals)],
            ZoomOut => vec![plain(Key::Minus)],
            ZoomActual => vec![plain(Key::Num1)],
            ZoomFit => vec![plain(Key::Num0)],
            RotateViewLeft => vec![plain(Key::Num4)],
            RotateViewRight => vec![plain(Key::Num6)],
            ResetRotation => vec![plain(Key::Num5)],
            MirrorView => vec![plain(Key::M)],
            TogglePanels => vec![plain(Key::Tab)],
            PixelMode => vec![plain(Key::Backtick)],
            BrushFromSelection => vec![cmd(Key::B)],
            Timeline => vec![cmd(Key::T)],
            Play => vec![plain(Key::Slash)],
            FramePrevious => vec![plain(Key::Comma)],
            FrameNext => vec![plain(Key::Period)],
            FrameFirst => vec![Shortcut::shift(Key::Comma)],
            FrameLast => vec![Shortcut::shift(Key::Period)],
            FrameNew => vec![cmd(Key::Period)],
            FrameNewEmpty => vec![cmd_shift(Key::Period)],
            TileMirror => vec![Shortcut::shift(Key::X)],
            TileFlip => vec![Shortcut::shift(Key::Y)],
            TileTurn => vec![Shortcut::shift(Key::Z)],
            Rulers => vec![cmd(Key::Semicolon)],
            RulersHold => vec![cmd_shift(Key::Semicolon)],
            Tool(crate::tools::Tool::Rulers) => vec![Shortcut::shift(Key::R)],
            Tool(crate::tools::Tool::Crop) => vec![Shortcut::shift(Key::C)],
            Tool(crate::tools::Tool::Divide) => vec![Shortcut::shift(Key::U)],
            Tool(crate::tools::Tool::ShapeStar) => vec![Shortcut::shift(Key::S)],
            Tool(t) => t.key().map(plain).into_iter().collect(),
            BrushSmaller => vec![plain(Key::OpenBracket)],
            BrushLarger => vec![plain(Key::CloseBracket)],
            Cancel => vec![plain(Key::Escape)],
            Find => vec![cmd(Key::K)],
            _ => Vec::new(),
        }
    }

    /// The clipboard's own keys reach Specks as cut, copy and paste requests
    /// rather than as key presses, so they cannot be moved or removed.
    /// (Other keys can still be added.)
    pub fn fixed(self) -> Option<Shortcut> {
        match self {
            Action::Cut => Some(Shortcut::cmd(Key::X)),
            Action::Copy => Some(Shortcut::cmd(Key::C)),
            Action::Paste => Some(Shortcut::cmd(Key::V)),
            _ => None,
        }
    }

    /// Holding the key down does it again and again.
    pub fn repeats(self) -> bool {
        use Action::*;
        matches!(
            self,
            Undo | Redo | ZoomIn | ZoomOut | RotateViewLeft | RotateViewRight | BrushSmaller | BrushLarger | FramePrevious | FrameNext
        )
    }

    /// Works even while a text box has the keyboard (with a command key).
    pub fn while_typing(self) -> bool {
        use Action::*;
        matches!(self, New | Open | Save | SaveAs | Close | Quit | Find)
    }

    /// Can be done with no image open.
    pub fn without_image(self) -> bool {
        use Action::*;
        matches!(
            self,
            New | Open | Quit | Paste | SwapColors | DefaultColors | Shortcuts | TabletSettings | FileNames | Interface | ScreenColors
        ) || matches!(
            self,
            ProofSetup
                | SeeGreys
                | Overview
                | Histogram
                | Gradients
                | ImportPalette
                | ExportPalette
                | Harmony
                | MixingPad
                | ReferenceOpen
                | TogglePanels
                | PixelMode
                | About
                | Tool(_)
        )
    }
}

/// The current bindings.
#[derive(Clone, Debug)]
pub struct Keymap {
    /// Actions whose keys are not the default ones.
    changed: HashMap<Action, Vec<Shortcut>>,
    lookup: HashMap<Shortcut, Action>,
    labels: Rc<HashMap<Action, String>>,
}

impl Default for Keymap {
    fn default() -> Self {
        Self::from_settings(&BTreeMap::new())
    }
}

impl Keymap {
    /// Build from the settings file's list of changes. Names and keys that
    /// mean nothing (to this version) are skipped; a key claimed twice
    /// goes to the first claimant.
    pub fn from_settings(saved: &BTreeMap<String, Vec<String>>) -> Self {
        let mut map = Self { changed: HashMap::new(), lookup: HashMap::new(), labels: Rc::default() };
        for action in Action::all() {
            if let Some(list) = saved.get(action.id()) {
                let mut keys: Vec<Shortcut> =
                    list.iter().filter_map(|s| s.parse().ok()).filter(|s: &Shortcut| s.reserved().is_none()).collect();
                if let Some(fixed) = action.fixed() {
                    keys.insert(0, fixed);
                }
                keys.dedup();
                map.changed.insert(action, keys);
            }
        }
        map.rebuild();
        map
    }

    /// The changes from the defaults, for the settings file.
    pub fn to_settings(&self) -> BTreeMap<String, Vec<String>> {
        self.changed
            .iter()
            .map(|(action, keys)| {
                let keys = keys.iter().filter(|k| Some(**k) != action.fixed()).map(|k| k.to_string()).collect();
                (action.id().to_owned(), keys)
            })
            .collect()
    }

    fn rebuild(&mut self) {
        self.changed.retain(|action, keys| *keys != action.defaults());
        self.lookup.clear();
        let mut labels = HashMap::new();
        for action in Action::all() {
            let mut keys = self.keys(action);
            // A key can only do one thing: the first action listed keeps it.
            keys.retain(|k| !self.lookup.contains_key(k));
            for k in &keys {
                self.lookup.insert(*k, action);
            }
            if keys != self.keys(action) {
                self.changed.insert(action, keys.clone());
            }
            labels.insert(action, keys.first().map(|k| k.label()).unwrap_or_default());
        }
        self.labels = Rc::new(labels);
    }

    /// The keys an action is on now.
    pub fn keys(&self, action: Action) -> Vec<Shortcut> {
        self.changed.get(&action).cloned().unwrap_or_else(|| action.defaults())
    }

    pub fn is_default(&self, action: Action) -> bool {
        !self.changed.contains_key(&action)
    }

    pub fn all_default(&self) -> bool {
        self.changed.is_empty()
    }

    /// What each action's first key looks like, for menus and tool tips.
    pub fn labels(&self) -> Rc<HashMap<Action, String>> {
        self.labels.clone()
    }

    /// What pressing this does. A key that needs Shift to type (`+` on
    /// many keyboards) also answers to its plain binding.
    pub fn action_for(&self, pressed: Shortcut) -> Option<Action> {
        self.lookup.get(&pressed).copied().or_else(|| {
            let plain = Shortcut { shift: false, ..pressed };
            (pressed.shift && pressed.is_typing()).then(|| self.lookup.get(&plain).copied()).flatten()
        })
    }

    /// Who has exactly this key.
    pub fn owner(&self, key: Shortcut) -> Option<Action> {
        self.lookup.get(&key).copied()
    }

    /// Give `action` a key: in place of the one at `slot`, or as one more.
    /// Whoever had the key loses it, and is returned.
    pub fn bind(&mut self, action: Action, slot: Option<usize>, key: Shortcut) -> Result<Option<Action>, &'static str> {
        if let Some(why) = key.reserved() {
            return Err(why);
        }
        let loser = self.owner(key).filter(|other| *other != action);
        if let Some(other) = loser {
            let mut keys = self.keys(other);
            keys.retain(|k| *k != key);
            self.changed.insert(other, keys);
        }
        let mut keys = self.keys(action);
        match slot {
            Some(i) if i < keys.len() && Some(keys[i]) != action.fixed() => keys[i] = key,
            _ => keys.push(key),
        }
        let mut seen = Vec::new();
        keys.retain(|k| !seen.contains(k) && (seen.push(*k), true).1);
        self.changed.insert(action, keys);
        self.rebuild();
        Ok(loser)
    }

    /// Take a key away from whatever has it.
    pub fn take(&mut self, key: Shortcut) {
        if let Some(action) = self.owner(key)
            && let Some(slot) = self.keys(action).iter().position(|k| *k == key)
        {
            self.unbind(action, slot);
        }
    }

    /// Take a key away from an action. The clipboard's own keys stay.
    pub fn unbind(&mut self, action: Action, slot: usize) {
        let mut keys = self.keys(action);
        if slot < keys.len() && Some(keys[slot]) != action.fixed() {
            keys.remove(slot);
            self.changed.insert(action, keys);
            self.rebuild();
        }
    }

    /// Put an action back on its default keys, taking them back from
    /// whatever has them now. Returns the actions that lost a key.
    pub fn reset(&mut self, action: Action) -> Vec<Action> {
        let mut losers = Vec::new();
        for key in action.defaults() {
            if let Some(other) = self.owner(key).filter(|other| *other != action) {
                let mut keys = self.keys(other);
                keys.retain(|k| *k != key);
                self.changed.insert(other, keys);
                losers.push(other);
            }
        }
        self.changed.remove(&action);
        self.rebuild();
        losers
    }

    pub fn reset_all(&mut self) {
        self.changed.clear();
        self.rebuild();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcuts_survive_the_settings_file() {
        for s in [
            Shortcut::plain(Key::B),
            Shortcut::cmd_shift(Key::S),
            Shortcut::shift(Key::Backspace),
            Shortcut { command: true, shift: true, alt: true, key: Key::F5 },
            Shortcut::plain(Key::Plus),
            Shortcut::plain(Key::OpenBracket),
            Shortcut::cmd(Key::Num0),
        ] {
            assert_eq!(s.to_string().parse::<Shortcut>(), Ok(s), "{s}");
        }
        assert_eq!(Shortcut::cmd_shift(Key::S).to_string(), "Ctrl+Shift+S");
        assert_eq!("cmd + shift + s".parse::<Shortcut>(), Ok(Shortcut::cmd_shift(Key::S)));
        assert!("Ctrl+".parse::<Shortcut>().is_err());
        assert!("Hyper+S".parse::<Shortcut>().is_err());
        assert!("Ctrl+NoSuchKey".parse::<Shortcut>().is_err());
    }

    #[test]
    fn the_defaults_are_consistent() {
        let all = Action::all();
        let mut ids = std::collections::HashSet::new();
        let mut keys = HashMap::new();
        for a in &all {
            assert!(ids.insert(a.id()), "two actions are called {}", a.id());
            assert!(GROUPS.contains(&a.group()), "{} has no heading", a.id());
            for k in a.defaults() {
                if let Some(other) = keys.insert(k, *a) {
                    panic!("{k} is the default for both {} and {}", other.id(), a.id());
                }
                assert!(k.reserved().is_none() || a.fixed() == Some(k), "{k} cannot be bound, yet {} defaults to it", a.id());
            }
        }
        let map = Keymap::default();
        assert!(map.all_default() && map.to_settings().is_empty());
        assert_eq!(map.action_for(Shortcut::cmd(Key::S)), Some(Action::Save));
        assert_eq!(map.action_for(Shortcut::plain(Key::S)), Some(Action::Tool(Tool::SelectRect)));
        assert_eq!(map.labels()[&Action::SaveAs], Shortcut::cmd_shift(Key::S).label());
        assert_eq!(map.labels()[&Action::Tile], "");
    }

    #[test]
    fn shift_is_forgiven_only_for_plain_keys() {
        let map = Keymap::default();
        // `+` typed with Shift still zooms in; Shift+B still picks the brush.
        assert_eq!(map.action_for(Shortcut::shift(Key::Plus)), Some(Action::ZoomIn));
        assert_eq!(map.action_for(Shortcut::shift(Key::B)), Some(Action::Tool(Tool::Brush)));
        // But an exact binding wins, and command keys are never loosened.
        assert_eq!(map.action_for(Shortcut::shift(Key::Backspace)), Some(Action::Fill));
        assert_eq!(map.action_for(Shortcut::cmd_shift(Key::O)), None);
        assert_eq!(map.action_for(Shortcut::cmd_shift(Key::S)), Some(Action::SaveAs));
    }

    #[test]
    fn binding_takes_the_key_from_its_owner() {
        let mut map = Keymap::default();
        // Give Tile the key the brush tool is on.
        assert_eq!(map.bind(Action::Tile, None, Shortcut::plain(Key::B)), Ok(Some(Action::Tool(Tool::Brush))));
        assert_eq!(map.action_for(Shortcut::plain(Key::B)), Some(Action::Tile));
        assert!(map.keys(Action::Tool(Tool::Brush)).is_empty());
        assert_eq!(map.labels()[&Action::Tool(Tool::Brush)], "");
        // Replace Redo's first key, keeping its second.
        assert_eq!(map.bind(Action::Redo, Some(0), Shortcut::plain(Key::F4)), Ok(None));
        assert_eq!(map.keys(Action::Redo), vec![Shortcut::plain(Key::F4), Shortcut::cmd(Key::Y)]);
        assert_eq!(map.action_for(Shortcut::cmd_shift(Key::Z)), None);
        // Binding a key an action already has changes nothing.
        assert_eq!(map.bind(Action::Redo, None, Shortcut::cmd(Key::Y)), Ok(None));
        assert_eq!(map.keys(Action::Redo).len(), 2);

        // The file remembers only what changed, and brings it back.
        let saved = map.to_settings();
        assert_eq!(saved.len(), 3);
        assert_eq!(saved["window.tile"], vec!["B"]);
        assert_eq!(saved["tool.brush"], Vec::<String>::new());
        let again = Keymap::from_settings(&saved);
        assert_eq!(again.action_for(Shortcut::plain(Key::B)), Some(Action::Tile));
        assert_eq!(again.keys(Action::Redo), map.keys(Action::Redo));

        // Resetting the brush takes B back.
        assert_eq!(map.reset(Action::Tool(Tool::Brush)), vec![Action::Tile]);
        assert_eq!(map.action_for(Shortcut::plain(Key::B)), Some(Action::Tool(Tool::Brush)));
        assert!(map.is_default(Action::Tile), "with its one key gone, Tile is back to having none");
        map.unbind(Action::Redo, 0);
        assert_eq!(map.keys(Action::Redo), vec![Shortcut::cmd(Key::Y)]);
        map.reset_all();
        assert!(map.all_default());
    }

    #[test]
    fn the_clipboard_keys_stay_put() {
        let mut map = Keymap::default();
        assert!(map.bind(Action::Save, None, Shortcut::cmd(Key::C)).is_err());
        assert!(map.bind(Action::Save, None, Shortcut::plain(Key::Space)).is_err());
        assert!(map.bind(Action::Save, None, Shortcut::cmd(Key::ControlLeft)).is_err());
        // Copy can gain a key, but not lose Ctrl+C.
        assert_eq!(map.bind(Action::Copy, None, Shortcut::plain(Key::F7)), Ok(None));
        map.unbind(Action::Copy, 0);
        assert_eq!(map.bind(Action::Copy, Some(0), Shortcut::plain(Key::F8)), Ok(None));
        assert_eq!(map.keys(Action::Copy), vec![Shortcut::cmd(Key::C), Shortcut::plain(Key::F7), Shortcut::plain(Key::F8)]);
        let again = Keymap::from_settings(&map.to_settings());
        assert_eq!(again.keys(Action::Copy), map.keys(Action::Copy));
    }

    #[test]
    fn a_muddled_settings_file_is_put_straight() {
        let saved: BTreeMap<String, Vec<String>> = [
            ("no.such.action".to_owned(), vec!["Q".to_owned()]),
            ("file.save".to_owned(), vec!["Ctrl+S".to_owned(), "gibberish".to_owned(), "Ctrl+C".to_owned()]),
            // Claims the key that New has by default: New is listed first and keeps it.
            ("window.tile".to_owned(), vec!["Ctrl+N".to_owned(), "F9".to_owned()]),
        ]
        .into();
        let map = Keymap::from_settings(&saved);
        assert!(map.is_default(Action::Save));
        assert_eq!(map.action_for(Shortcut::cmd(Key::N)), Some(Action::New));
        assert_eq!(map.keys(Action::Tile), vec![Shortcut::plain(Key::F9)]);
    }
}
