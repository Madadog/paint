# Specks

A paint program for pens and tablets, written in Rust with [egui](https://github.com/emilk/egui).

![Specks with a painting of a coast open, its layers, and the sliders of an adjustment layer](docs/screenshot.png)

- **Tablet input** — pressure, tilt, the eraser end and barrel buttons, read
  straight from the tablet driver rather than through mouse emulation.
- **Twenty-five brush engines** behind nearly 80 ready-made brushes, every setting editable.
- **Simulated materials** — pencils, charcoal, pastel and crayons worked out from
  how they press on the paper, wear and leave themselves behind; and brushes of
  hairs that bend, trail and run dry, with paint that mixes on the canvas and
  piles up in ridges; and watercolour that flows, dries with a dark rim and
  shines through, and that runs into the last stroke while it is wet; and nibs that spread, run out of ink and make blots.
- **Brushes of other programs** — Krita's bundles and presets, Photoshop's
  `.abr`, Procreate's and GIMP's brushes come in with their settings, as sets that can be
  searched, renamed and passed on.
- **Steady lines** — smoothing as you draw, a brush that hangs behind the pen on a
  string, strokes evened out once drawn, and ends that run to a point.
- **Many images, many views** — each image opens in its own window inside the
  main window, and an image can have several views at different zoom, rotation
  and mirroring that all update live as you paint.
- **Shapes you can see** — lines, rectangles and ellipses are drawn with the
  real brush while you drag, and so is the Shift+click straight line while
  Shift is held.
- **Symmetry** — paint across a mirror, four ways, or as a kaleidoscope
  round a centre, with every brush and with the shape tools.
- **Crop** — to any shape, and straight, by drawing along what leans; or by four
  free corners, which makes a page photographed aslant square
- **Rulers** — guides, vanishing points, directions and ovals that strokes keep to
- **Selections** — box, oval, magic wand, and a lasso that is free, straight
  or clings to the edges in the picture; add, subtract and
  intersect; feathering; painting, filling and clearing keep inside the
  selection; move, cut, copy and paste (to and from other programs too).
- **Filling line art** — gaps in the lines are closed, the colour goes under
  them, and a drag or a line drawn round fills many areas at once.
- **Gradients** — linear, radial, conical or mirrored, of any number of
  colours you can edit and keep, or just into the background colour or into
  nothing, mixed perceptually, and shown as you drag.
- **Filters and adjustments** — brightness, hue, levels, curves, exposure,
  vibrance, colour balance, selective colour, a channel mixer, photo filters,
  black and white, gradient maps, blurs of four
  kinds, sharpen, noise reduction, cleaning scans, clouds and more, shown on the image while you move the sliders,
  and any of them kept on the layer to be changed later.
- **Transform, warp and scale** — a frame with handles moves, scales, turns and
  flips the selection or a whole layer, pulls it into perspective by its
  corners, or bends it by a mesh, shown live; brushes push, swell, shrink and
  twirl the picture under the pen; **Image ▸ Scale Image** resamples
  everything with a choice of methods.
- **Seamless textures** — the image shown beside itself, and brushes that go
  over its edges and in again on the other side.
- **Filling holes** — what is selected is filled with what could be there, pieced
  together from what is round it.
- **Retouching** — brushes that heal blemishes by themselves, and make what is
  there lighter, darker, more or less colourful.
- **Adjustment layers and clipping** — change the colours of everything below a
  layer, and change your mind later; keep a layer inside the one under it.
- **Layer effects** — shadows, glows, outlines, bevels, satin, and colours,
  gradients and patterns over a layer or group, that follow the paint under
  the pen.
- **Time-lapse** — how a picture was painted, recorded as you go and saved as
  a video or a GIF.
- **Overview** — the whole image in a small window to steer by, mirrored or in
  greys if wanted; and images shown in greys or as the colour-blind see them.
- **Reference images** — pictures to look at while painting, in windows that
  stay in front; a click takes a colour from them.
- **Shapes that stay shapes** — a **Vector** tab in the toolbox, apart from
  the painting tools, draws paths, boxes and ovals that can be picked up
  again at any time: moved, scaled, turned, recoloured, and reshaped node by
  node; added together and cut out of one another; painted with gradients
  and repeating pictures, grouped, and outlined with any brush.
- **Text that stays text** — typed straight onto the image, in any font on the
  computer and any script, with parts of it in other fonts, sizes and
  colours, wrapped in a box or set along a path. Click it again later to
  change it, or arrange it like any other shape.
- **Comics** — a page laid out in panels, each with a folder of layers that
  shows only inside it, parted further by drawing a line; and balloons for
  speech, thoughts and shouts that grow with what is said in them, with a
  tail to pull to whoever says it.
- **Pixel mode** — a **Pixel** tab of tools that paint every pixel whole or
  not at all: pencil, fill, line, box, oval, dithered gradients, shading along
  a ramp; with **animation** on a timeline, onion skins, tags and sound, and
  **tilemaps** that make their tiles as you paint, or choose them to join up;
  and images that **keep to a palette** whose colours can be swapped. Out it goes as an animated
  GIF, a sprite sheet, or a map for the Tiled editor, on square, isometric or
  hexagonal grids.
- **A choice of colour pickers** — square, triangle or wheel, in HSV, HSL or
  the perceptual OKLCH, over sliders for RGB, HSV, HSL, OKLCH and CMYK.
- **Colours that go together** — opposites, neighbours, shades and mixes of the
  colour in hand, and the main colours of a picture, to click or keep.
- **Palettes and gradients** of Adobe's programs, GIMP, Krita, Procreate and others, in and out.
- **Colour spaces** — an image works in sRGB, Display P3, Adobe RGB, Rec. 2020,
  ProPhoto RGB, linear light, or whatever ICC profile its file came with; it
  can be converted to another, and the profile goes back out with the file.
  The pickers reach every colour the image can hold, and a wide-gamut screen
  can be sent them as they are. **View ▸ Proof Colours** shows the image as a
  printer would print it, sheets and sizes in millimetres or inches, **File ▸ Save for Print…** writes it in the inks of a
  press as PDF, TIFF or PSD, and CMYK files open.
- **Brushes and colours at the pen** — a pop-up with a colour wheel, the last
  colours and twelve brushes, opened by a key or a pen button.
- **A mixing pad** — lay colours side by side and work them into each other as
  on a palette; blue and yellow make green there, and under brushes that mix
  like paint.
- **Kept selections** — put by in the image under a name, and in `.psd` files
  as channels; layers can be locked and labelled with a colour.
- **Colouring line art** — dab colours roughly between the lines, and each area
  is filled from its dab, gaps and all, while you go on dabbing.
- **Copies to send** — a flattened JPEG, PNG or WebP in any size, with how it
  looks and how many bytes it takes shown before it is written.
- **Recorded steps** — what was done to one image, done to another or to a
  folder of files, with every step open to change; also [without a
  window](#without-a-window), from the command line.
- **Everything by name** — Ctrl+K finds any command, tool, filter or brush.
- **Yours to set up** — every keyboard shortcut can be changed, and shortcuts,
  saved brushes, colours, tool options and the tablet curve are remembered.
- Layers with 29 blend modes, opacity and alpha lock, in **groups** that fade,
  blend and hide as one, with **masks** that hide part of a layer or group
  without rubbing it out; unlimited-feeling undo (100 steps, copy-on-write so
  it stays cheap); 16-bit-per-channel pixels, kept in PNG, TIFF and
  OpenRaster files when you ask for them.
- Opens and saves PNG, JPEG, WebP, BMP, TGA, TIFF, GIF (animated too), QOI
  and layered OpenRaster (`.ora`, readable by Krita, GIMP and MyPaint), and
  works with other programs' own files: Photoshop (`.psd`), Krita (`.kra`), GIMP
  (`.xcf`) and SVG drawings both ways, maps of the Tiled editor both ways, and
  sprites of Aseprite to open.

## Getting it

Every push to the repository is built and tested on Linux, Windows and macOS,
and the programs are kept for a while with each run of
[the build](../../actions/workflows/build.yml); versions with a number are under
[Releases](../../releases). There is nothing to install: unpack it and start
`specks`. The programs are not signed, so Windows and macOS warn about them the
first time: *More info ▸ Run anyway* on Windows; on a Mac, try to open it once
and then allow it under *System Settings ▸ Privacy & Security*.

On PCs it needs a 64-bit processor from about 2009 or later (x86-64-v2). For
anything older, build it yourself without `.cargo/config.toml`.

On Linux, to have Specks among the other programs, put `specks` on your path,
`specks.desktop` in `~/.local/share/applications` and `specks.svg` in
`~/.local/share/icons/hicolor/scalable/apps`.

A release is made by pushing a tag: `git tag v0.2.0 && git push origin v0.2.0`.

## Building and running

You need Rust 1.95 or newer (that is what egui 0.38 asks for; developed with 1.97).

```sh
cargo run --release              # start with a blank image
cargo run --release -- a.png b.ora   # open files
cargo test                       # 733 tests
```

On Linux the build needs ALSA's development files, for playing sounds
(`libasound2-dev` on Debian and Ubuntu, `alsa-lib-devel` on Fedora); with
`--no-default-features` it is built without sound and needs nothing. The X11,
Wayland and graphics libraries are loaded at run time, so it uses whatever the
system provides — X11 or Wayland, Vulkan or OpenGL.

```
specks [OPTIONS] [FILES…]
  --renderer <wgpu|glow>   graphics back-end (default wgpu, falls back to glow)
  --no-tablet              don't read the pen directly; treat it as a mouse
  --simple-dialogs         ask for file names in a plain box, not the system dialog
  --settings <FILE>        keep settings in this file instead of the usual place
  --no-settings            start with the defaults and remember nothing
  --brush-sheet <PNG>      render a sample of every brush to a file and exit
```

With any of the options below it opens no window, and needs no display: it goes
through the files named, or those in a folder, and writes what comes of them to
new ones. See *[Without a window](#without-a-window)*.

If the window stays black or fails to open, try `--renderer glow`. If the
system file dialog does not appear (it goes through the desktop portal on
Linux), use `--simple-dialogs`.

## Without a window

```sh
specks --to png *.psd                              # other kinds of files
specks --to jpg --size 1600 --quality 80 --out web photos/
specks --do clean.specksteps --out done scans/     # recorded steps
specks --do "My steps" --to ora drawing.png        # those kept in Specks
specks --size 400% --method shapes sprite.png      # pixel art by its shapes
specks --info *.ora                                # only say what they hold
```

`--to` gives the format (png, jpg, webp, bmp, tga, tiff, gif, qoi, ora, psd, kra,
xcf or svg), and everything Specks opens can go in. `--do` does recorded steps, from a
`.specksteps` file or by the name they have in **Edit ▸ Recorded Steps…**, and can
be given several times. `--size` then scales the image: `50%`, `800x600`, `800x` as
wide, `x600` as high, or `1200` for the longer side; `--method` is smooth, sharper,
linear, nearest or shapes. `--out` names a folder for the results, made if it is
not there; otherwise they go beside the files. `--ending` goes at the end of each
name. Nothing is written over: a number is added to the name, or with
`--replace` what was there before goes, but never the file that is being read.

The names of the files written go to standard output, one on a line, and what
there is to say about them to standard error. It ends with 1 if something could not
be done to some file, and with 2 if the command makes no sense. On Windows a
prompt does not wait for it unless it is started with `start /wait specks …`.

## Tablets

| Platform | How the pen is read | Pressure | Tilt | Eraser end | Barrel buttons |
|---|---|---|---|---|---|
| Linux, X11 | XInput2, on a second connection to the X server | yes | yes | yes | pan / pick colour |
| Linux, Wayland | `tablet-unstable-v2` via [octotablet](https://crates.io/crates/octotablet) | yes | yes | yes | pan / pick colour (configurable) |
| Windows | Windows Ink via octotablet | yes | yes | yes | configurable |
| macOS | the tablet data in AppKit's mouse events, read by an event monitor | yes | yes | yes | whatever the tablet's driver makes of them |
| Any | touch screens that report force are used as pressure | yes | – | – | – |

**Edit ▸ Tablet Settings…** shows which back-end is in use, the devices it
found, a live pressure read-out, and a pressure curve (firmness, a dead zone at
the light end, and where full pressure is reached) that applies to every brush.

How each brush responds is set per brush under **Brush settings ▸ Pen
dynamics**: pressure → size, pressure → flow, speed → size, speed → flow and
tilt → tip stretch. Without a tablet, strokes are drawn at full pressure and
the speed settings still apply.

On Wayland a pen has its own cursor, separate from the mouse pointer's, and
what compositors show for it varies; Specks hides it and draws a small ring at
the pen's position instead (plus the brush outline over an image). Where Specks
draws its own title bar (GNOME), the pen is ignored over it: move and resize
the window with the mouse or the keyboard.

> **What has and has not been tested.** No real tablet was available during
> development, so nothing here has been tried on hardware. What stands in for
> it:
>
> - *Wayland.* The back-end is tested against a mock compositor
>   (`src/tablet/wayland_tests.rs`) that announces a tablet and sends pen
>   input the way a real one does: position, pressure, tilt, the eraser end,
>   barrel buttons, timing, and both versions of the tablet protocol. The whole
>   program was then run under a headless compositor (sway) with a scripted pen
>   fed through the same path, to see strokes, pressure, the eraser and the
>   interface respond.
> - *X11.* Everything but the pen was exercised under a virtual X server with a
>   simulated mouse. The XInput2 back-end starts and listens there; its pen
>   events have never been seen.
> - *Windows and macOS* builds are tested on every push, but no one has painted
>   with one yet. On macOS the part that decides what AppKit's events mean
>   (where the tip lands and lifts, pressure, tilt, the eraser end, a pen
>   that was near before the program was) is tested on its own; the part
>   that asks AppKit for them has never met a Mac or a pen.
>
> If the pen misbehaves, `--no-tablet` falls back to plain pointer input, and
> `RUST_LOG=specks=debug` prints what the pen reports (arriving, leaving, tip and
> button changes) to the terminal. On start-up Specks prints the back-end it chose
> (and, on X11, the pen devices it found).

## Brush engines

| Engine | What it does | Presets |
|---|---|---|
| Simulated pencil and chalk | Works out how a worn stick rests on the paper, rubs off and wears | Graphite HB, Graphite 2H, Graphite 6B, Vine charcoal, Pressed charcoal, Soft pastel, Wax crayon |
| Simulated hairs and paint | Bends each tuft of hairs, and follows the paint between them and the canvas | Hog flat, Filbert, Fan, Sable round, Ink brush full and going dry, Dry brush |
| Simulated watercolour | Lets water flow on the paper, carry pigment along and dry | Watercolour round, Watercolour wash, Watercolour on damp paper, Watercolour dry brush, Watercolour clear water |
| Simulated pen and ink | Parts the tines of a nib by force, and follows the ink through the slit | Dip pen flexible and broad edge, Fountain pen, Pen on blotting paper |
| Stamp | Stamps a tip along the stroke — round, textured or shaped, with scatter, jitter and paper grain | Pencil, Soft graphite, Marker, Hard round, Soft round, Watercolour, Chalk, Charcoal, Rake, Sponge, Splatter, Leaves, Sparkles, Wet edges, Normal map, Hard eraser, Soft eraser |
| Airbrush | Sprays continuously: linger to build up | Airbrush |
| Ink | Sharp, pressure-tapered lines with even opacity | Ink pen, Fine liner, Brush pen |
| Calligraphy | A flat nib held at a fixed angle | Calligraphy |
| Bristle | Separate hairs that leave streaks; press harder to engage more | Flat bristle, Round bristle, Dry brush |
| Spray | Scatters particles inside the brush area | Spray paint, Speckle |
| Sketch | Joins up with nearby earlier points for shading, webbing and fur | Sketchy, Shaded, Web, Fur |
| Curves | From each place of the stroke a curve goes back to an earlier one | Ribbon |
| Threads | Threads pulled along behind the pen as if on springs | Threads |
| Hatching | Ruled lines, one way or crossed, that stay where they are on the image so that strokes join up | Hatching, Cross-hatching |
| Grid | Marks in the cells of a grid, larger the harder you press; or the image made coarse | Halftone, Pixelate |
| Fill outline | Fills what you draw round, as you draw | Fill outline |
| Pixel | Aliased pixels for pixel art | Pixel |
| Smudge | Smears the paint already on the layer | Smudge |
| Mixer | Picks colour up from the canvas and blends it with the brush colour | Wet oil, Oil paint, Blender |
| Blur | Softens what is under the brush | Blur |
| Sharpen | Brings out edges and detail, up to a point however often you go over them | Sharpen |
| Warp | Pushes the picture about without smearing it: along with the pen, outwards, inwards, or round | Push, Grow, Shrink, Twirl |
| Clone | Paints with pixels from elsewhere in the image (Ctrl-click sets the source) | Clone stamp |
| Heal | Covers blemishes with texture from elsewhere, in the colours of what is round them | Spot heal, Heal from |
| Dodge and burn | Makes what is there lighter, darker, more or less colourful | Dodge, Burn, Fade colour |

`docs/brush-sheet.png` shows a stroke of every preset. Edit any brush in the
**Brush settings** tab — the preview at the top redraws as you change it — and
**Save** adds it to **My brushes**.

**Wet edges**, among a brush's basics, lets the paint of a stroke run to its
edges and thin within, as watercolour does. A stamping brush can also paint **A
normal map** instead of the colour in hand: which way a surface faces, for the
light in games, taken from how the pen leans, or from the way the stroke goes
if the tip turns with that.

**At the pen.** Shift+`W`, or a button of the pen (**Edit ▸ Tablet Settings**),
opens a ring where the pen is: a wheel for the colour, the colours last used,
twelve brushes, and their size and opacity. Choosing a brush closes it, and so
does painting on beside it. The brushes are those used last; right-click one in
the list and tick **In the Pop-up Ring** for it always to have its place there.

**Mixing like paint.** On a screen blue and yellow make grey, as colours are
mixed there as light is. Wet and smudging brushes with **Mix like paint** on,
as **Oil paint** has it, mix them as pigments do: blue and yellow make green,
red and white a clear pink. It is worked out from how much of each part of the
spectrum a colour sends back.

**Simulated pencil and chalk.** The brushes under **Simulated** do not stamp a
picture of a pencil mark; they work one out. The end of the stick is a surface
of its own, and so is the paper, as deep in millimetres as real paper is. At
every step the stick sinks in until what it touches carries the force of the
hand, so a light touch meets only the highest fibres, and a hard one fills the
paper. What touches rubs off as there is load and way (Archard's law of wear)
and hides the paper by how thick it lies; a place that is full takes no more.
The stick wears where it rubs, so an end held one way for a while gets broad
there, and turning it finds an edge. Lean the pen over and a pencil lies on its
side. Under **Stick** are what it is made of, its softness (for graphite by
grade, from 9H to 9B), the force at full pressure in newtons and the angle of
the point; under **Paper texture** five sheets, from smooth to canvas, and how
deep and how large they are. The laws are those of physics, and so are the
sizes and forces; how fast each material wears and where it crushes was set by
eye within what is likely, not measured.

**Simulated hairs and paint.** Each tuft of the brush is a springy rod held in
the ferrule. As the hand goes down it bends; its tip holds on to the canvas by
friction and is pulled along once the rod pulls harder than that, so the tips
trail behind the hand, swing round in curves and spring back at the end. Every
tuft carries paint of its own, and every place of the canvas has a layer of it,
in millimetres. Where they touch the two trade and mix: a full tuft lays a
film, a dry one takes wet paint up and carries it on, what is in the way is
shoved aside into ridges, and no paint is made or lost on the way. As it runs
out the brush catches only the high places of the sheet. Thick paint hides what
is below, thin paint lets it through, and the light from the upper left shows
the ridges. **Wet canvas** says how wet the paint is that is on the layer
already; with **Paint** at nothing the brush only blends. How high the paint
stands is kept beside the picture: the next stroke catches on the ridges of the
last, and they show through what is painted over them. Undo brings them back;
whatever else is done to a place, such as a fill, a filter or another kind of
brush, makes it even, and files hold the picture only. Bending and friction are worked
out for a rod that is about to buckle; how readily paint goes from one to the
other was set by eye.

**Simulated watercolour.** A stroke leaves a film of water with pigment in it,
and while you paint on the film goes its ways: it levels out, flows from high to
low, and dries. Dry paper holds the edge where it is; there it dries the
fastest, water comes after it from within and brings pigment, and so the dark
rim comes about. Pigment settles sooner in the valleys of the paper
(**Granulation**), the water lifts some of it again, and a wet stroke led into
one that is half dry pushes its pigment away. On **Damp paper** there is no edge
to hold it, and the paint runs far and softly.

**Dries in** says how long it takes until all is dry. It goes on drying when
you lift the pen, and a stroke begun before that runs into the last one: two
colours go over into each other while both are wet, and lie over each other when
the first is dry. A full brush trades paint with what is there, so you can drop
a colour into a wash; clear water (no **Pigment**) lifts paint and pushes it
aside. Undo goes back stroke by stroke, to paint as wet as it was then. Anything
else, such as another tool, another kind of brush or saving, has it dry first, and
so does **Edit ▸ Dry Wet Paint**; without **Stays wet** each stroke dries at
once, as it does with symmetry on.

What is left is a filter for the light, worked out in ten bands of the spectrum: two
layers let through the square of one, so a colour gets deeper and turns in hue as
it gets thicker, and blue over yellow is green. Such brushes are set to
**Multiply** for that; on an empty layer they cover only as much as they darken.
The water is a model in rough steps, not the full equations of a fluid.

**Simulated pen and ink.** The two tines of a pointed nib are springs: they part
as you press, the more so when the pen is pulled towards the hand, and the line
is as wide as they are apart across the way it goes. The slit points to where
the pen leans, or by **Angle** without a pen that tells. Through it comes so
much ink a second, in mm³. Draw slowly and the line gets all it can hold; draw
wide and fast and it gets paler, until the film between the tines breaks and
each draws a line of its own. **Broad edge** is a nib of one width for
lettering, **Round point** a fountain pen whose ink shows where it lies thick.
Hold the pen still and a blot grows, with the root of the time; the more the
**Paper soaks up**, the further the ink creeps along its fibres.

**Warping by brush.** The Warp brushes bend the picture as if it were on
rubber. **Push** takes it along with the pen; **Grow**, **Shrink** and
**Twirl** work while the pen moves, and go on while it is held still. What is
under the brush is read once from the layer as it was when the stroke began, so
going over a place again and again in one stroke bends it further without
blurring it. They keep inside the selection, follow the pressure and go with
symmetry. **Strength** in the tool bar says how far the picture goes along, or
how fast it changes.

**Retouching.** Paint over a blemish, a wire or a scratch with **Spot heal**:
when the stroke ends, the place that is most like its surroundings is looked
for, and laid over it in the colours of what is round it. **Heal from** takes
the texture from where you Ctrl+click. Go a little past the blemish on all
sides, as the edge of the stroke is what the colours are taken from. With **From
all layers** these brushes and the clone stamp copy what the whole image
shows, so that the work can go on an empty layer of its own.

**Dodge** and **Burn** lighten and darken, mostly the **Shadows**, **Middle
tones** or **Lights** as the brush says, and the same brush can add or take away
colour. Like paint, they do no more in one stroke than their opacity, however
often it goes over a place. They work on masks too.

**What moves a brush.** Beside the plain sliders for pressure, speed and tilt,
**Moved by the pen and chance** leads anything about the pen — pressure, speed,
tilt, direction, chance, distance, time — through a curve of your own to
anything about the brush: its size, opacity, angle, spacing, colour and so on.
A brush can also have a **second brush** that paints along with it and leaves
only what both do, **paper** made from a picture, an edge drawn as a curve or
hard to the pixel, and go on painting while the pen is held still.

**Tips from pictures.** Under **Tip**, **From File…** makes a stamp of any
picture: of its dark parts, as for a scan of a mark on white paper, or of what
is solid if some of it is clear. Brushes of GIMP's (`.gbr`, `.gih`) can be read
too. A tip that has colours can paint with them as they are, like a rubber
stamp, or lend only its light and shade to the colour in hand.
**From Image** makes one of what the selection holds, or of the whole image in
front. The tip goes wherever the brush is saved.

### Steady lines

Four settings of any brush, under **Brush settings ▸ Basics**, help the hand:

- **Smoothing** steadies the line as it is drawn; the more of it, the further it
  lags behind.
- **String** hangs the brush behind the pen, which shows as a line between them.
  It goes only where it is pulled, so wobbles shorter than the string do nothing,
  and you can turn the pen round it before going on for a sharp corner.
- **Even out after** draws the stroke once more, without its wobbles, when the pen
  lifts. Its ends and corners stay where you put them.
- **Point at the start** and **at the end** bring it to a point over so many
  pixels, whatever the pressure. With the line tool that makes speed lines.

The **Comic pen** has the last two set.

### Brushes from other programs

**Import…** in the **Brushes** tab, or dropping files on the window, adds
brushes as a set of their own. **Find a brush** searches all sets. Sets can be
renamed, removed, and exported to a file (`.speckbrushes`) for another computer.

| | What comes over |
|---|---|
| **Krita** (`.bundle`, `.kpp`) | All its engines but dynamic brushes and filters other than blurring, sharpening, dodging, burning and taking colour away: pixel, colour smudge, sketch, bristle, spray, hatching, curve, grid, particle, shape, normal map, quick (marker), clone and distort (deform) brushes, with their tips, patterns, masking brush, and what pressure, speed, tilt and the rest do through their curves. All 117 brushes that come with Krita 4 and 5 do. Presets that use Krita's own tips find them if Krita is installed |
| **Photoshop** (`.abr`, any version) | Tips, shape dynamics, scattering, texture, dual brush, colour dynamics, transfer, noise, wet edges, build-up, and the tool's mode, opacity and flow; mixer, smudge and eraser brushes too. Groups become sets |
| **Procreate** (`.brush`, `.brushset`) | The tip, the grain and the name, sets in their order, and the settings whose names say what they do: spacing, scatter, turning, count, what pressure does to size and opacity, chance. Sizes are a guess, as the format is not written down. Tips and grains out of Procreate's own library are not in such files, and are told of. Not yet tried with files from Procreate itself |
| **GIMP** (`.gbr`, `.gih`) | The tip, or all tips of a pipe and how they take turns, and the spacing |

They are played by Specks's own engines, so they come close rather than being
the same to the pixel; most of Krita's are hard to tell apart. What a file
holds that has no counterpart is listed after the import.

## Working with windows

- **File ▸ New / Open** put each image in its own window. **Window ▸ New View of
  This Image** adds another window onto the same image.
- **Window ▸ Tile / Cascade** arrange them; **Maximise** in a window's bottom
  bar fills the work area. Drag title bars to move, edges to resize.
- Each view has its own zoom, rotation and mirror (bottom bar of the window, or
  the keys below). Rotating or mirroring a view never changes the image.
- The tools, colours, brush and layer panel follow whichever window is in front.

**Window ▸ Overview** keeps the whole image in sight in a small window, with a
frame round what its own window shows: press in it to go there, turn the wheel
over it to come closer. It can show the image mirrored or in greys all the while,
which is how faults in a drawing and in its lights and darks come to notice.

**Window ▸ Histogram** shows how much of the image, or of the layer's own paint, is
how light, or how red, green and blue, and follows along as you work. Only what
is selected counts, if anything is. Point at a level for how much there is of it;
below stand how much has run into either end, where nothing is left to tell
darks or lights apart.

**View ▸ See Images** shows the images themselves another way: **In greys**, or as
people see them who are red-blind, green-blind or blue-blind. Nothing in the
images changes, the status bar says so as long as it lasts, and a click there
ends it.

## Layers, groups and masks

The layer list is at the bottom right, top layer first. Click a row to work
on it, double-click to rename it, and click the eye to hide it. Above the
list are the active row's blend mode, opacity and **Lock alpha**, and the
buttons that add, copy, delete, move and merge rows.

**Groups.** **Group** (Ctrl+`G`) puts the active layer in a group of its
own; **▲** and **▼** then carry layers into a group, through it and out the
other side, and carry a group with everything in it. A new layer made with
a group selected goes inside it. The triangle beside a group's name folds
its rows away. Hiding a group hides all of it, and **Dup** and **Del** take
the whole group. **Ungroup** (Ctrl+Shift+`G`) takes the group apart and
leaves its layers; **Merge** on a group makes one layer of it.

A group left as it is changes nothing to look at: its layers blend with
what lies below, just as before they were grouped. Give the group an
opacity, a blend mode or a mask and it is flattened first and then treated
as one picture — so a group at 50% fades as a whole instead of letting its
lower layers show through its upper ones. **Isolate** asks for that
flattening even without any of those, which keeps a Multiply or Screen
layer inside the group from reaching what is underneath the group.

**Masks.** **Mask ▸ Add Mask** gives the active layer or group a mask: a
picture of its own, where black hides the layer, white shows it and greys
do so in part. With something selected the new mask shows just the
selection. The mask appears as a small picture at the end of the row; click
it (or **Paint on: Mask**, or Ctrl+`\`) and every tool that paints works
on the mask instead of the layer — brushes, the eraser (which shows the
layer again), fill, gradients for a soft fade, shapes, filters such as
blur and invert, Move and Transform. Colours count by their lightness.
Click the layer's name to paint on the layer again.

Shift+click the mask's picture to switch it off and on. **Select From
Mask** turns what shows into a selection, **Apply Mask** removes for good
what the mask hides, and **Delete Mask** throws the mask away and shows
the whole layer. Merging a layer down works its mask in. **Move** takes a
layer and its mask along together, or the mask alone while that is being
painted on; **Transform** changes whichever of the two is.

**Clipping.** **Layer ▸ Clip to Layer Below** (or **Clip** above the list)
shows a layer only where the one under it has paint: shading that cannot run
over the edge of what it shades. Several layers can be clipped to the same one;
a small arrow marks their rows.

**Adjustment layers.** **Adjust** under the list, or **Layer ▸ New Adjustment
Layer**, adds a row that has no paint but changes the colours of all that is
below it: brightness, hue, levels, curves, colour balance and the other colour adjustments of
the Filter menu. Pick the row and its settings show under the list, to be set
differently at any time. It has an opacity and a mask like any other (with
something selected, a new one works only there), it can be clipped to change
just one layer, and inside a group with **Isolate** on it changes only that
group.

**Effects.** **fx** under the list, or **Layer ▸ Layer Effects**, opens a window
that shows the effects of the layer or group that is picked: a shadow, a glow,
a colour, a gradient or a picture that repeats all over it, folds of light and
shade as on satin, a glow or a shadow along the inside of its edges, an outline
outside, inside or across the edge, and a bevel: edges raised or sunk with a
light on them, rounded or cut. The list is as they lie on one another. A
gradient runs from edge to edge of what is on the layer, or of the canvas, and
the picture can be what was copied, what is selected, or a file; an outline
can be of either instead of one colour. They are made from what the layer
shows, its mask included, each time it changes, so they follow a stroke as it
is drawn. There can be several of each, each with a colour, an opacity, a blend
mode and a size. **Paint** fades the paint and leaves the effects: at 0% only
the shadow or the outline is left. Shadows, glows and satin fade by a **Shape**
and a bevel's slope rises by one: straight, or a dome, a roof, rings, steps and
others, or one drawn by hand as a curve. A bevel has a second one for its
**Shine**, as of metal, and can have a **Texture**: a picture that repeats, by
which its surface is uneven like stone or leather. A glow can go through a
**Gradient** from where it begins to where it has faded, and an inner one can
come **From the middle**. With **Range** a glow or a slope gets to its full
strength sooner, and with **Noise** shadows and glows fade in specks. **Copy** and **Paste** take them from layer
to layer, and **To Paint** makes them part of the paint, as merging the layer
does. Rows with effects are marked **fx**.

**Locks and labels.** Right-click a row to lock it, or **Layer ▸ Lock**: nothing
then paints on it, moves it, merges it or deletes it until the padlock in its
row is clicked. A locked group locks all it holds. The same menu gives the row
a colour to know it by. Both go into `.ora` and `.psd` files. What is done to
the image as a whole, such as scaling or flattening it, is done to locked layers too.

**Several at once.** Ctrl+click picks another row, Shift+click all up to it.
What the buttons and the Layer menu do is then done to all of them: group,
merge, copy, hide, delete; and the Move tool moves them together. Drag rows to
put them elsewhere in the list; drop them on a group to put them inside.

## Reference images

**View ▸ Reference Images ▸ Open…** shows pictures in small windows of their own
that stay in front of the images you paint on. Click in one to take a colour
from it, turn the wheel to zoom, drag to move the picture about. **Mirror** and
**Grey** show it the other way round or without its colours. **Keep a Copy of
This Image in View** does it with the image in front as it is now. They are
back the next time Specks starts.

## History

The **History** tab on the right lists every step taken on the image in
front, oldest at the top. Click a step to go back to how the image was after
it; the steps undone wait below, greyed, and a click on one of them goes
forward again — until something new is done, which takes their place. Each
image keeps its last hundred steps.

## Time-lapse

**File ▸ Time-lapse…** records how an image is painted. While **Record this
image** is ticked, a picture of it is taken whenever it has changed, twice a
second at most, strokes in progress included; what is only being tried out,
such as a gradient that is still being dragged, is left out. That is done on
the side, and painting does not wait for it. An hour of it takes some
15 MB, which go into the image's `.ora` file, and the recording goes on when
the file is opened again. **Record new images** starts one with each.

**Play** shows it there and then, and it can be saved in full, at 30 pictures a
second, or no longer than so many seconds: as WebM (VP8), which browsers and
most players show, or as a GIF. The finished picture stays for two seconds at
the end. There is no MP4: what that needs is not free for everyone to use.

## Shapes and selections

**Line, rectangle and ellipse** are painted with the current brush as you
drag, so what you see is what you get when you let go — bristles, scatter,
opacity and all. Holding **Shift** with a painting tool shows the straight line
a click would draw from the end of the last stroke. A brush that is slow to
draw a large shape shows a plain outline while the pointer is moving and the
real thing when it rests.

**Select box, oval, lasso and magic wand** mark the part of the image that
edits may touch; marching ants show its edge. While something is selected,
brushes, the eraser, fill, shapes, **Clear** and **Fill** all stay inside it,
and soft (feathered or anti-aliased) edges fade the paint accordingly.

- Start a selection with **Shift** to add to the current one, **Alt** to take
  away from it, both to keep only the overlap — or pick the mode in the tool
  bar. A plain click with a selection tool lets the selection go.
- The **lasso** is drawn freely, from point to point, or **along edges**: click
  on the outline of something, move along it, and the line finds its way by what
  is in the picture, from the active layer or the whole image. Click where it
  goes astray to hold it there. In both, Backspace takes the last point back,
  and a click on the first point, a double click or Enter closes the line.
- **Feather** in the tool bar softens the edge of the next selection. The
  magic wand has a tolerance, and can pick one connected area or every
  matching pixel, from the active layer or the whole image.
- The **Move** tool drags the selected pixels (the whole layer if nothing is
  selected). **Edit ▸ Cut / Copy / Paste** work through the system clipboard,
  so pictures copied in other programs paste in as a new layer. **Copy What Is
  Seen** (Ctrl+Shift+C) takes all layers together, as they look.
- **Select ▸ All / Deselect / Invert / Layer Contents**, and **Image ▸ Crop to
  Selection**.
- **Select ▸ Grow / Shrink / Feather / Border** change the outline of what is
  already selected, by a number of pixels: outwards (corners come out round),
  inwards, softened, or cut down to a band along the edge. Soft edges stay
  soft when grown or shrunk. While the slider is pulled the image shows what
  would be selected, with red over the rest. Shrinking leaves a selection that runs along
  the image's edge where it is, unless you ask otherwise.
- The selection is part of undo, and follows the image when it is flipped,
  rotated, scaled, resized or cropped. Changing only the selection does not
  mark the image as unsaved.

**Keeping selections.** **Select ▸ Keep Selection…** puts what is selected by
in the image under a name; **Kept Selections** has them all, to be selected
again, added to what is selected, taken from it or cut with it. They go along
when the image is scaled, turned or cropped, and into `.ora` and `.psd` files;
Photoshop has them among its channels, and its saved selections come here.

**Painting the selection.** **Select ▸ Paint the Selection** (Shift+Q) turns the
selection into something to paint on: red lies over what is not selected, black
adds to it and white takes it away, and every tool, filter and gradient works on
it, soft edges and all. Shift+Q again makes a selection of it. Meanwhile it is a
row of its own among the layers, whose opacity is how strong the red is; it is
never in a file or an export.

**Select ▸ Colours…** selects by colour: what is like the colours you click in
the picture there (with Shift more of them, with Alt ones to leave out), or the
reds, yellows, greens, cyans, blues, magentas, shadows, middle tones or lights.
**Reach** says how far it goes, and what is at the limit is half selected.

## Filling

The **Fill** tool (`G`) gives an area the foreground colour. Hold and go on over
others like it to fill them as well, all as one step; or choose **Encircle** and
draw round some areas to fill all that are closed within the line.

- **Close gaps** — openings in the lines up to this wide count as closed, and
  the colour ends in a straight line across them. A shape that only becomes
  narrow is still filled to its tip.
- **Grow** — the colour goes this much further, under the lines, and never out
  on their other side. With the lines on a layer above and **All layers** ticked,
  nothing pale shows along them.
- **Tolerance** says how different colours may be and still be one area;
  without **Contiguous** every pixel alike is filled, wherever it is.

The magic wand finds its areas the same way, and the **Pixel** tab's fill closes
gaps too.

**Edit ▸ Fill From Around It…** (Ctrl+Shift+Backspace) takes something out of a
picture: select it, with a little of what is round it, and the place is pieced
together from parts of the rest that fit, so that grass goes on as grass and a
row of bricks as a row of bricks. Faint steps in tone between the pieces are
evened out. If something turns up in it that does not belong, let it copy only
from **Close by**, or keep that thing out by filling in two goes. It can go by
all layers, and be put on a layer of its own. It works best where what is round
the selection is of one kind; where something half hidden has to be made up, the
result is a guess.

## Symmetry

**Symmetry**, on the tool bar of the brush, eraser and shape tools, makes the
image repeat what is painted on it — every copy laid down as you draw, and
all of them one undo step.

- **Left and right** and **Top and bottom** paint across a mirror line;
  **Four ways** across both.
- **Turned** paints so many copies, each turned a step further round the
  centre; **Kaleidoscope** adds the mirror image of each. **Copies** sets
  how many, from 2 to 32.
- The lines are drawn over the image while a painting tool is held. They
  cross in the middle of the canvas unless **Centre** says otherwise.

Each copy is painted by a brush of its own, so a slanted nib slants the other
way in the mirror and brushes that smear or mix do so where they are. Marks
that depend on chance — scatter, bristles, spray — are alike rather than
identical. Symmetry belongs to the image's window, not to the picture: it is
not saved with the file and undo leaves it alone. **Edit ▸ Keyboard
Shortcuts…** can give turning it on and off a key.

## Seamless textures

**View ▸ Repeat Canvas Across** and **Down** show the image beside itself, and
what is painted over an edge comes in again on the other side, with every
brush, the eraser, lines and shapes, smudging, warping and cloning. Blurs and the
like look over the edges too, and filling and the magic wand go round them. To make
a picture join up with itself, paint along
its edges with **Spot heal**: they are gone in a stroke or two.

## Rulers

The **Rulers** tool (Shift+R) puts lines over the image for strokes to keep to:

- a **guide** is a line. A stroke that begins near it runs along it. Boxes,
  selections, gradients and shapes join up with guides, and so does what is
  moved, by its sides or its middle;
- a **parallel** ruler is a direction: strokes run that way wherever they begin;
- a **vanishing point** is what strokes head for or come from, for drawing in
  perspective;
- an **oval** leads strokes round its middle, in ovals of its shape, large and
  small.

Drag to put one down; drag its line or its ends to change it, or type numbers
into the tool bar; Del removes it. **Lay out** has whole sets: the middle, thirds,
and perspectives of one, two and three points. With several rulers a stroke goes
by the one it first heads along, which is settled within a few pixels; the ways
it could go are shown under the pointer. The line tools, and the line that
Shift+click draws, turn to a ruler only if they nearly run by it already.

**View ▸ Rulers** (Ctrl+;) hides them, and **Keep to the Rulers** (Ctrl+Shift+;)
leaves them showing without holding anything to them. They belong to the image:
they are undone with it, turn and scale along with it, and are saved in `.ora`
files. Upright and level guides go to and from `.psd` files too.

**Lining things up.** What is dragged with the Move and Transform tools, a
shape, and the crop frame line up by themselves with the sides and the middle
of the canvas and of what is on its other layers, when they come near; a line
shows with what. Hold **Ctrl** to move freely, or switch it off with **View ▸
Line Up What Is Moved**.

## Gradients

The **Gradient** tool (`N`) fills the selection — or the whole layer — with
colours running into one another. Press where it should start and drag to
where it should have run its course; the gradient is on the image as you
drag, and **Shift** keeps the line to 15° steps.

- **Linear** lays the colours in bands across the line; **Radial** in rings
  round the point where the drag began; **Conical** sweeps them round that
  point like the hand of a clock, starting along the line; **Mirrored** is
  linear, and the same again behind the starting point.
- It runs from the **foreground to the background** colour, from the
  **foreground to transparent**, which leaves what is underneath showing
  through, or through the colours of a **saved gradient** — Rainbow, Sunset,
  Fire and a few more come ready-made. **Reverse** turns it round.
- Past the end of the line the last colour carries on, unless it is set to
  **Repeat** from the beginning or to run **Back and forth**.
- **Edit…** opens the gradient editor, which stays open while you work.
  Each colour is a marker under the bar: click between markers for another
  colour, drag one to move it, and give the one picked a colour (the
  foreground or background colour, or one of its own) and an opacity. Two
  markers at the same place make a hard edge. **New**, **Duplicate** and
  **Delete** look after the list, which is kept in the settings file.
  **Window ▸ Gradients** opens it too.
- **Import…** there takes in the gradients of GIMP and Krita (`.ggr`), of SVG
  pictures, and of Photoshop (`.grd`; those that it makes by chance are left
  out). They look the same when **Blend** is set to **Plain**, as those programs
  mix. Dropping such a file on the program does it as well. **Export…**
  writes the one that is picked as `.ggr` or `.svg`, or all of them as `.grd`.
- **Blend** chooses how the colours in between are found. **Perceptual** (the
  default) mixes in OKLab, so the steps look even and blue-to-yellow passes
  through colours rather than grey. **Plain** mixes the image's own numbers,
  the way layers and brushes mix.
- **Opacity** and **Mode** work as they do for brushes, and like all paint a
  gradient respects the selection's soft edges and a layer's alpha lock.

## Filters and adjustments

The **Filter** menu changes the pixels of the current layer — all of it, or
the part inside the selection, soft edges included. Each one that has
settings opens a small box at the side so the image stays in view, and the
image shows the result as the sliders move; untick **Preview** to see it as it
was. However large the image and slow the filter, that keeps up with the hand:
while you pull at a slider you see a draft, made from a smaller copy of what is
on the screen, and as soon as you let go the exact result takes its place. You
can go on pulling before it is done. **Apply** makes it one undo step, and **Filter ▸ Repeat** (Ctrl+`F`)
does the last one again with the same settings.

Tick **Keep it changeable** and the filter stays on the layer instead: the paint
is kept as it is and shown through it. **Layer ▸ Filters on the Layer**, or a
click on **filters** in the layer's row, lists those there are. Each can be set
differently, switched off, made weaker, moved up or down the list, which is the
order they work in, or taken off, whenever you like. What is painted there goes
through them as you paint, shapes and text stay shapes and text, and the
layer's mask hides what they have made. They work on all of the layer, whatever
is selected. Those that look at the whole picture (radial blur, taking out noise,
cleaning a page, offset) catch up when the pen is lifted, which takes a moment on
a large image. **To Paint** makes them part of the paint; merging the layer and
applying its mask do too. They are kept in `.ora` files; in `.psd` and `.svg` files
they are part of the paint.

A group can have them as well: all that is in it is laid together and goes
through them as one picture, and each of its layers can still be painted on.
Merging the group makes one layer of it, which keeps them. In `.psd` and `.svg`
files such a group is one layer.

- **Brightness and contrast**, **Hue and saturation** (Ctrl+`U`), and
  **Levels** (Ctrl+`L`), which shows how the layer's tones are spread and
  lets you set the black point, white point and midtones, and how dark and
  light the result may get. **Automatic** sets the points to the darkest and
  the lightest that is there.
- **Curves** (Ctrl+`M`) — a line from dark to light to pull about: up where the
  image should be lighter, down where darker. Click the line for a point, drag
  it, double-click it to take it out, and Ctrl+click it for a corner. **All** works on red, green and blue
  alike, after what each of them has of its own. **Automatic** stretches each of
  the three to its whole range, which also takes a tint or a veil away.
- **Exposure** — more or less light in stops, as if the picture had been taken
  so, with light added to the darks and the middle tones on their own.
- **Vibrance** — makes weak colours stronger and leaves strong ones much as they
  are, and skin more than other colours; or all of them alike.
- **Colour balance** — pushes the darks, the middle tones and the lights, each
  on their own, from cyan to red, from magenta to green and from yellow to
  blue. **Keep how light it is** lets only the colour change.
- **Selective colour** — more or less cyan, magenta, yellow or black ink in the
  reds only, or the yellows, the greens and so on, or in the whites, the greys
  or the blacks: redder lips with everything else left alone. **Of what is
  there** changes the ink a colour has by that part of it, **Of all** by that
  much whatever it has.
- **Channel mixer** — makes the red of the result from any mixture of the
  image's red, green and blue, and likewise its green and its blue. **In
  greys** makes one mixture of them for a black and white picture, such as
  mostly red for dark skies.
- **Photo filter** — a coloured glass before the lens: warm, cool, sepia or any
  colour, as dense as you like, and the picture stays as light as it was unless
  you say otherwise.
- **Black and white** — with a say in how light the reds, yellows, greens,
  cyans, blues and magentas each come out, and a tint for all of it if wanted.
- **Gradient map** — gives each colour the one a gradient has at its
  brightness: the gradient's start for the darks, its end for the lights. Pick
  a saved gradient or make one there, as in the gradient editor. Where the
  gradient is see-through, the colour stays as it was.
- **Screentone** — the tones as dots, lines, waves or crossed lines, larger the
  darker it is, as in comics and newspapers: how far apart, at what angle, in
  any ink on any paper, or **In print**, as cyan, magenta, yellow and black at
  an angle each. **Flat tones** keeps to a few sizes of mark. As an adjustment
  layer clipped to a layer painted in plain greys, it is a sheet of tone that
  can be painted and changed at any time; in **Multiply**, its paper lets what
  is below show.
- **Colours of another picture** — takes over how the colours of another picture
  lie, its warmth, its contrast, which of them go together: of an open image, a
  reference image or a file. As much of it as you like, and with its own lights
  and darks if they are to stay. As an adjustment layer it brings several layers
  from different places together.
- **Invert colours** (Ctrl+Shift+`I`), **Desaturate**, **Posterise** and
  **Threshold**.
- **Gaussian blur**; **Motion blur**, along a line at any angle; **Radial
  blur**, round a place in the image or out from it; and **Lens blur**, as a
  lens out of focus: small lights become the shape of its opening, round or
  with three to eight sides, and **Glow of the lights** makes them stand out.
- **Sharpen** (an unsharp mask: amount, radius and a threshold that leaves
  smooth areas alone); **High pass**, which keeps only what differs from its
  surroundings, about a middle grey, for a layer in **Overlay** to sharpen with;
  and **Median**, which takes out specks and keeps edges.
- **Take out noise** — smooths the grain of a photograph, and what saving as JPEG
  made of it, by taking the mean of places that look alike, so that edges and
  detail stay. It finds out how much there is; the sliders say how many times that
  is to go, for light and for colour.
- **Clean a scanned page** — makes the paper of a scanned or photographed page an
  even white, whatever shadows and tint lay on it, and the lines dark. **Take the
  paper away** leaves only what is drawn, for a layer over your colours.
- **Pixelate**, **Add noise** (coloured or grey) and **Clouds**, which fills the
  layer or the selection with soft lumps from the foreground to the background
  colour: a start for skies, smoke, stone and paper.
- **Offset** — moves everything, and what goes out on one side comes in on the
  other. By half, it brings the seams of a texture to the middle, to be painted
  or filled over.

Colour adjustments leave transparency alone. Blurs, sharpening and the like move
paint about, and so can carry it into the clear pixels round it — unless the
layer has **Lock alpha** on, when the colours change and the shape stays. On
a very large layer the slower filters wait until you let go of the slider.

## Colouring line art

**Layer ▸ Colour Line Art…** puts two layers under the lines: *Dabs*, to paint
on, and *Colours*, which it fills. Dab a colour roughly on each area with a hard
brush; the areas are filled right up to the middle of the lines around them,
and follow while the window is open, with each stroke still one step to undo.

- Areas with no dab stay clear. Several dabs on one area share it out.
- **Close gaps** — gaps in the lines up to this wide let no colour through, and
  neither do lines that stop a little short of the edge of the picture. A strip
  that merely gets thinner for a bit is not a gap.
- **Lines from** — how dark a line is at least: lower for faint pencil, higher
  for dirty paper.
- A dab that slips over a line counts only where most of it is.

Lines may be alone on a layer or on white paper, which is then set to multiply.
**Done** hides the dabs; opening the window again goes on from them, in a saved
`.ora` file too, as long as the two layers keep their names.

## Copies to send

**File ▸ Export a Copy…** (Ctrl+Shift+E) writes the flattened image to send or
to put on a page, and shows it beforehand pixel for pixel, with the size of the
file; tick **As it was** to compare.

- **JPEG** — by quality, or the best quality that stays within so many
  kilobytes. What is clear gets a colour behind it. **Sharp colour edges** keeps
  colour at its full size, for red lettering and the like.
- **PNG** and **WebP** — exactly as the image is, clear parts too.
- **PNG of few colours** — 2 to 255 of them, chosen to suit the image, dithered
  or not.

The copy can be scaled, by a share or to so many pixels, and goes in sRGB unless
its colour profile is to go along. It is never put over the image's own file
unasked, and the image itself stays as it is.

**File ▸ Export Each Layer…** writes a PNG of every layer, with its opacity, mask,
filters and effects: for a game, an animation or a printer that wants the parts.
All are as large as the image, or cut down to what is painted; a group can be one
picture, and hidden layers can come too. The files are numbered from the bottom
up and have the layers' names.

## Recorded steps

What is done to one image can be done to others. **Edit ▸ Record Steps** begins
keeping what you do: filters and adjustments, adding, merging and moving layers,
their opacity, mode, effects, names and locks, masks, turning, trimming and
scaling, cropping, selections made by command, by colour or kept by name, filling from
what is around, comic panels. Undoing takes a step
out again. Strokes and whatever else is drawn by hand are left out.

**Edit ▸ Recorded Steps…** shows what was kept. Each step can be switched off,
moved, taken out or set anew — scaling by a percentage, say, turned into “the
longer side 2000 px”. A crop takes the same part of every image, or the same
pixels if you say so, and keeps the shape it was given. **Play** does them to the image in hand, as one step to
undo; **Do to Files…** does them to any number of files while you go on working,
and writes the results to a folder or beside each file, in its format or another,
never over a file that is there. Steps that cannot be done to an image are
passed over and told of at the end. They are kept in the settings file, and
Ctrl+K finds them by name.

**Key** gives the steps a key of their own, taken from whatever had it: click it
and press one. **Export…** saves them to a `.specksteps` file to keep or to give
to others, and **Import…** reads such files; steps a version of Specks does not
know are left out, and it says so.

## Transforming and scaling

The **Transform** tool (`T`) puts a frame round what is selected on the active
layer — or round everything on it, if nothing is selected.
With a **group** or **several layers** picked it takes all of them at once: paint,
masks, and shapes and text, which stay shapes and text. A selection then takes
its part out of every layer of paint among them.

| Drag | Does |
|---|---|
| inside the frame | moves it; **Shift** keeps to one direction |
| a corner | scales both ways; **Shift** keeps the shape |
| the middle of an edge | scales one way |
| outside the frame | turns it about its middle; **Shift** snaps to 15° |

**Alt** scales about the middle instead of the far side, and pulling a handle
through the far side flips. The tool bar has the same things as numbers, plus
quarter turns and mirroring. The image shows the result as you go, in every
window that has it open.

With **Distort** chosen the handles change the block's shape instead of its
size: each corner goes where you drag it, and the middle of a side takes
both its corners along. The pixels follow as a flat sheet seen at an angle
would — in perspective, with straight lines staying straight — so a picture
can be leant, tapered, or fitted to a wall or a screen in a photograph.
**Shift** keeps a corner to one side of the block and brings the corner at
that side's other end to meet it, which is how things narrow as they recede.
Choose **Frame** and the frame is back, round the new shape, to move, scale and
turn it as a whole. A shape that would fold the sheet over is not taken.

**Mesh** lays points over the block in rows and columns. Pull a point and the
picture round it follows, in smooth curves through all the points, or take hold
of the picture anywhere between them. **Shift** keeps to straight across or
straight down; a press beside the picture moves all of it. The two numbers say
how many parts the mesh has: fewer bend the whole in one sweep, more bend small
places by themselves, and changing them keeps the bend there is. **Straighten**
takes the bend out. Frame, corners and mesh can be used in turn on the same
block, and the pixels are still resampled only once.

Shapes stay shapes through all of this: distorted or bent, their lines go where
the picture beside them goes, and can still be changed node by node. Text has to
become shapes for that, and does; moved, scaled and turned it stays text.

**Enter** (or **Apply**) keeps the result and **Esc** (or **Cancel**) puts
everything back; undo while the frame is up also puts it back. Anything else
that changes the image — another tool, a menu command, saving — keeps the
result first, so a transform is never left half done, and it is always one
step to undo. The selection ends up where its pixels went.

**Layer ▸ Flip and Turn** does the plain ones without the frame: it mirrors what
is selected, or the layers and groups that are picked, or turns them by a
quarter, about their own middle. The commands can be given keys and recorded as
steps; while the frame is up they work on what is in it. What lands beyond the
edge of the image is cut off.

- Moves, quarter turns and mirroring copy pixels exactly; nothing is blurred.
  The frame keeps to whole pixels while it is square to the image.
- Anything else is resampled smoothly (bilinear, from pre-shrunk copies when
  the result is smaller, so reductions do not shimmer). **Hard pixels**
  copies the nearest pixel instead, for pixel art. **By shapes**, beside it, has
  pixel art that is turned or made larger keep its slopes and outlines clean,
  with none but its own colours.
- However many times the frame is dragged before Enter, the pixels are
  resampled once, from the original.
- While the frame is up, the image is worked out no finer than it can be seen at
  the zoom you have, which keeps large layers under the hand; Enter works it out
  in full.
- Layers are the size of the canvas: what is moved off it is cut away when
  the transform is applied. (Until then it is all still there.)

**Image ▸ Scale Image…** stretches or shrinks the whole image — every layer
and the selection — to a new size in pixels or per cent, by bicubic, Lanczos,
linear or nearest-pixel resampling, or **Pixel art, by its shapes**, which
draws slopes and curves finer as it grows (Scale2x and Scale3x). **Image ▸ Canvas Size…** changes the size
without scaling anything.

An image knows how large it is **on paper**: how many of its pixels go to an inch.
**File ▸ New** makes one of a sheet's size (A4, B5, Letter and others) at the
resolution you set, and there, in Scale Image and in Canvas Size, sizes can be typed
in millimetres or inches as well. To print the same pixels larger or smaller, tick
**Keep the pixels as they are** in Scale Image and type the size. `.ora`, `.psd`,
PNG, JPEG, TIFF and BMP files carry it, both ways, and Save for Print starts from
it. Point at the size in the status bar to see it. Pixel mode leaves all this
out.

## Cropping

The **Crop** tool (Shift+C) puts a frame over the image; Enter, or a double click
in it, cuts the image down to what it holds. Draw the frame, pull its sides and
corners (Alt does both sides at once, Shift keeps the shape), drag inside to
move it and outside to turn it. The tool bar has shapes for it to keep to, and its
size and turn as numbers. What is selected is where it starts.

To set something straight that leans, hold Ctrl and drag along what should be
level or upright, such as a horizon. The frame shrinks to fit on the image as it
turns, unless **Keep to the image** is off: then it can reach past the edges, which
adds empty canvas there.

**Perspective** makes square what was photographed aslant: a page, a painting on a
wall, a screen. Put the four rings on its corners; the lines between them should
run along what is on it. How wide and high it really is follows from how it
recedes, if the picture has not been cropped before; or pick a shape for it, such as
A4, or type a size. Shapes, text and tilemaps in the image become paint. While a corner is
dragged, what is round it shows large beside it.

Otherwise every layer, mask and frame is cropped, and shapes and text stay what they are. A
tilemap becomes paint if the frame is turned. In pixel mode pixels stay whole.

## Vector shapes

The toolbox has two tabs. **Paint** holds the tools that work on pixels;
**Vector** holds the ones that draw *shapes*: paths, boxes, ovals and text
that are kept as geometry and painted afresh whenever they change, so they
stay sharp however often they are moved, scaled or turned. Choosing a tool
by its key turns to its tab.

Shapes live on **layers of shapes**, marked *shapes* in the layer list. The
drawing tools use the active layer if it is one, and otherwise make one
(**Layer ▸ New Vector Layer** does so by hand). Such a layer has opacity, a
blend mode, a mask and a place in groups like any other, and follows the
image when it is flipped, rotated, scaled, resized or cropped — by moving
its shapes, not by resampling its pixels.

| Tool | Key | Does |
|---|---|---|
| Arrange | `Q` | Click a shape to pick it; drag to move it. Its frame has handles to scale it and a knob to turn it |
| Nodes | `K` | Reshape a path: drag its nodes and their control points |
| Pen | `P` | Draw a path node by node |
| Shape box | `U` | Drag out a box |
| Shape oval | `Y` | Drag out an oval |
| Shape star | Shift+`S` | Drag out a star, or a polygon if its depth is 0%, of 3 to 100 points |
| Text | `A` | Write text, change text that is there, set text along a path (see [Text](#text)); it is on both tabs |

**Colours.** A new shape takes the foreground colour: as its **fill**, or as
its **outline** if *Fill* is unticked in the tool bar. With both ticked, the
outline is in the background colour, so that it stands out from the fill; the
little squares in the tool bar show what the next shape will get. For a
shape that is picked, the same tool bar shows what it has: tick or untick the
fill and the outline, click a square to give that part the foreground
colour, and set the outline's width. The
square next to it paints that part with the gradient tool's gradient. A
path with neither fill nor outline is not painted at all: it is a guide,
shown dashed while these tools are in use.

**Gradients.** On a layer of shapes the **Gradient** tool (`N`) paints the
shape you drag over, from where the drag begins to where it ends, with the
colours, kind and repeat set in the tool bar. If several are picked it runs
across all of them. A shape that has only an outline gets it there, and **Alt**
puts it on the outline of any other. From then on it is the shape's own and
moves, scales and turns with it. Pick the shape and the tool shows the
gradient's ends: drag one to lay it differently. A radial one has a third, which
makes an oval of it.

**Brushed outlines.** The list beside the outline's width says what it is drawn
with: a plain line, or **the brush in hand**, whichever the brush tool has, with
its tip, texture and scatter. The outline is drawn afresh whenever the shape
changes, always the same way. *Lighter at the ends* has the brush press gently
where a line begins and ends. Smudging, mixing, blurring and cloning brushes
need paint to work on and cannot draw outlines.

**Dashes, ends and corners.** The next list has the usual dashes and dots, whose
lengths can then be changed (they are counted in widths of the line, so they
grow with it), and says whether the ends are round, flat or square and the
corners round, sharp or cut. Before a shape is drawn the same list is for the
ones to come.

**Patterns.** *Pattern* fills the picked shapes with a picture that repeats:
what was last copied, what is selected in the image, or a file, GIMP's patterns
(`.pat`) included. A shape with only an outline gets it there. The same list
then has its size, turn and opacity, and the gradient tool shows one piece of it
with a corner to move it by and two sides to turn and stretch it.

**Arrange.** A click picks the shape under the pointer — the active layer's
if there is one there, else the topmost — and makes its layer the active
one. Then:

| Drag | Does |
|---|---|
| the shape | moves it; **Shift** keeps to one direction |
| a corner of the frame | scales both ways; **Shift** keeps the proportions |
| the middle of a side | scales one way |
| the knob above the frame | turns it about its middle; **Shift** snaps to 15° |

**Alt** scales about the middle instead of from the far side. The frame
turns with the shape, so a turned box still scales along its own sides. The
arrow keys nudge by a pixel (ten with **Shift**), **Del** removes the shape,
and the tool bar has **Raise**, **Lower** and **Duplicate**. **Esc** lets go
of the shape.

**Several at once.** **Shift**+click picks another shape as well, or lets go of
one; a drag from an empty place picks all that lie wholly inside the box it
draws; **Ctrl+A** picks every shape on the layer. They then have one frame, and
are moved, scaled, turned, recoloured, raised and removed together. **Ctrl+G**
groups them: from then on a click picks the whole group, and a double-click one
shape of it alone (and after that a click another of the same group).
**Ctrl+Shift+G** takes the group apart. Groups can lie in groups. **Line up**
puts their edges or middles in line, or makes the gaps between them even; a
shape that is picked alone is lined up with the image.

**From one image to another.** With shapes picked, **Ctrl+C**, **Ctrl+X** and
**Ctrl+V** copy, cut and paste them as shapes, in the same image or another.
Other programs find them on the clipboard as the text of an SVG drawing, and
such a text copied elsewhere is pasted as shapes here.

**Combine** makes one shape of them, painted like the lowest:

| | |
|---|---|
| Add together | all that any of them covers |
| Cut out of the lowest | the lowest, less whatever the others cover |
| Keep the overlap | what every one of them covers |
| Leave out the overlap | what one covers and the other does not |
| Join ends | one path of several open ones, each joined to the next by the nearest ends |

Curves stay curves, with no more nodes than it takes. Text can be combined too,
and is a shape from then on.

A text is a shape like the rest: its frame is the box round its lines, and
scaling or turning it does not blur it. Double-click it, or press **Edit
text** in the tool bar, to take it up with the Text tool. A text set along a
path has no frame, since it goes where its path goes: dragging it, or the
arrow keys, slide it along the path, and **Off the path** sets it straight
again where it started. Move or reshape the path and the text follows;
remove the path and the text is set straight.

**Nodes.** Click a path to see its nodes: squares where it turns a corner,
dots where it runs through smoothly. Drag a node to move it. The picked
node shows its two control points, which set how the curve leaves it;
drag one and the other stays in line with it (**Shift** makes them the same
length too, **Alt** moves the one alone and makes a corner of the node).
Double-click the line to put a node there without changing the shape;
double-click a node to switch it between corner and smooth. **Del** removes
the node, **Cut here** cuts the path at it (a closed path is opened there, an
open one becomes two), and the tool bar opens or closes the path, or reverses
the way it runs. Boxes and ovals are paths too: an oval is four smooth nodes.

**Pen.** Click to put down corners; press and drag to pull a curve out of
the node instead. The line from the last node follows the pointer to show
what the next click would add. Click the first node to close the path, or
click the last one again (or press **Enter**) to leave it open.
**Backspace** or **Ctrl+Z** takes the last node back, **Esc** gives the whole
path up. A path is one step to undo however many nodes it has.

Brushes, the eraser, fill, filters and the transform tool work on pixels and
leave a layer of shapes alone, saying why. **Layer ▸ Rasterise Layer** turns
the shapes into ordinary paint for good; merging the layer down or applying
its mask does the same.

## Text

With the **Text** tool (`A`), click where the text should start and type: it
appears on the image at a caret, in the foreground colour. Or drag, to draw a
box that the lines wrap in; it grows downwards with the text.

What you are used to from writing anywhere else works here too: the arrow
keys, Home and End, with Ctrl by whole words or to either end, with Shift to
pick letters; a click puts the caret down, a drag picks, a double click picks a
word and a triple click a line; Ctrl+X, C, V and A; Ctrl+Z takes back the last
thing done to the text and Ctrl+Y does it again. Letters copied from one text
to another keep their look. Input methods write at the caret.

Take hold of the text just outside its letters to move it, or anywhere with
Ctrl held. The grips at its sides make its box wider and narrower, and wrap
its lines if they were not wrapped so far.

The tool bar sets how it looks. **With part of it picked, a change is for that
part; with nothing picked, for all of it** — and only what you change: making
everything larger leaves a red word red. The colour goes the same way: choose
another foreground colour and what is picked takes it.

- the **font** — the list has a box to find one by name; the first two,
  Ubuntu Light and Hack, come with Specks, and the rest are the fonts on the
  computer — and which of the family's faces (Bold, Italic…; Ctrl+B and
  Ctrl+I go there and back);
- its **weight**: fonts that slide (called variable fonts) have sliders for it,
  and for whatever else of them can be anything in between: their width, their
  slant. **As the font has it** puts them back. The faces that the font's maker
  named are in the list of faces like any others;
- the **size**, in pixels: the height of the font's em square, as in other
  programs;
- **U**nderlined (Ctrl+U) and **S**truck through;
- **Left**, **Centre** or **Right**: which way the lines run from the point
  you clicked, or which side of the box they keep to; **Justified** makes both
  sides straight;
- **Wrap**: whether the lines are wrapped in a box;
- **Down**: the lines run from top to bottom, and follow one another from
  right to left (see Scripts, below);
- **hyphens**: pick a language, and words are divided by its rules where that
  fills the lines of a box better. Without one, words are divided only at the
  soft hyphens (U+00AD) in them, which show where a line ends with one and
  nowhere else;
- the room between **lines**, as a multiple of what the font asks for, and
  extra room between **letters**;
- **Smooth** edges, or — unticked — every pixel either inked or not, which
  is what pixel art wants;
- **Editable**: the text stays text (below). Unticked, it is painted onto
  the active layer like paint from a brush — inside the selection, on the
  mask if that is what is being painted, and only onto what is already
  painted where **Lock alpha** is on — and is paint from then on. (On a
  layer of shapes, text is a shape either way.)

**Ctrl+Enter**, **Apply** or a click away from the text keeps it, and **Esc**
(or **Cancel**) gives it up. As with the transform tool, anything else that
changes the image — another tool, a menu command, saving — keeps it first, and
a text is one step to undo. A text with nothing in it leaves nothing behind.

**Text that stays text.** An editable text is a shape on a layer of shapes
(see [Vector shapes](#vector-shapes)): on the active layer if it is one,
otherwise on a new one named after what the text says. The Text tool marks
a text when the pointer is over it; click, and the caret is in it again with
the tool bar showing its font, size and the rest there. Change the words or the
settings and keep it as before: that is one step to undo, and none at all if
nothing was changed. It keeps its colour unless another is chosen while it
is in hand. Emptied, it is removed. The **Arrange** tool moves, scales and
turns it, and double-clicking it there takes it up as well.

**Text along a path.** Bring the Text tool's pointer near the line of a path
— anything the Pen or the Shape tools drew — and the path lights up
with a dot on it: click, and the text starts there and runs along the path,
each letter turned to the way the line goes. Left, Centre and Right say
whether the dot is where the text starts, has its middle, or ends. Take hold
of it just outside the letters, or with Ctrl, to slide it along; with a text in
hand, a click by a path puts it on that path. **Off the path**, in the tool bar
when it is picked with the Arrange tool, sets it straight again. A path that closes on itself
is gone round and round; on an open one, letters that would be past the end
are left out. Further lines run alongside below the first, on the other side
of the path.

The text stands on the left of the line as the path was drawn: above a path
drawn from left to right, and round the outside of a box or an oval. The
Nodes tool's **Reverse** runs a path the other way, which puts its text on
the other side. A path that is only there to carry text need not show:
pick it and untick both **Fill** and **Outline**. A path with neither is
not painted, and appears as a dashed line while the Vector tab's tools or the
Text tool are in use.

**Scripts.** Letters are put together the way their font wants it: kerning and
ligatures, Arabic letters joined, the signs of Indian scripts moved to where
they belong. Hebrew and Arabic run from right to left, also with English or
numbers in the middle, and lines are broken where each script allows it. In a
line from right to left the arrow keys go the way they point. Letters a font
does not have come from Specks' own fonts, which have plain symbols and emoji
in outline, or else from a font of the system's that has them. Room between
letters is not put into words whose letters join.

In lines that run **down**, Chinese, Japanese and Korean letters stand
upright, one below the other, with the brackets and dots their font has for
such lines; Latin letters and numbers lie on their side. Down is then the way
the arrow keys go on, and left is the next line. Text along a path goes as the
path goes.

**Emoji** are in colour where the computer has a font of them, whatever font
is chosen; a letter of any other font that has colours of its own keeps those
too. They go as transparent as the text's colour is, and have no outline.
They are left out where a text is combined with other shapes.

## Comics

**Layer ▸ Comic Panels…** lays the page out in rows of panels: how many to a
row and how tall each row is beside the others, the margin, the room between
them and how wide their lines are, with the page shown as it will be. The
panels are ordinary shapes on a layer of their own, so **Arrange** and
**Nodes** reshape them. With **A folder for each panel** ticked there is a
group of layers under them for each, masked to its panel: what is painted in
it never spills over, and the next panel's drawing is apart from it. *Read from
right to left* numbers them as manga is read.

**Divide**, in the Vector tab, parts a panel in two: drag a line through it
from one side to the other, slanting if you like (**Shift** keeps it level or
upright). The tool bar has the gap it leaves. It works on any closed shape, and
on several at once if the line goes through them; if it goes through one that
is picked, only those that are picked are parted. **Layer ▸ Folders for
Panels** then makes folders for the panels of the active layer that have none.
The folder of the panel that was parted stays, with what is drawn in it.

**Balloons** go round a text. Pick one in the Text tool's bar, before writing
or after: *Speech*, *Caption*, *Thought* or *Shout*, with the room inside it, its
line, and the colours of both. It grows with what is written. Pull the dot at
the tip of its tail to whoever is speaking, with the Text tool or with
**Arrange**: it stays there however much is said, and moves only when the whole
balloon is moved. Pulled back inside the balloon, no tail is seen. A text that
is begun where the active panel's folder does not show goes on a layer on top
instead.

Everything stays as it is in `.ora` files. Photoshop's files get the balloons as
paint, and drawings (`.svg`) get them as paths.

## Pixel mode

![Pixel mode: a small animation over a tilemap, with the timeline and the Tiles panel](docs/pixel.png)

The **Pixel** tab of the toolbox (or `` ` ``) is for work where each pixel
counts. While it shows:

- its tools paint every pixel wholly or not at all, in exactly the colour
  chosen, and answer to the keys of the tools they stand in for: `B` is the
  pencil, `R` the pixel box;
- selections have no soft edges, transforms copy pixels rather than blending
  them, text is written without smoothing, and **Image ▸ Scale Image** starts
  out on *Nearest*;
- a new image starts at 64 × 64 with nothing on it, small images open large,
  at a whole number of screen pixels to each of theirs, and the palette comes
  first in the colour panel.

It is the same image and the same layers as in the other tabs, so a sprite can
be blurred and a painting can be touched up by the pixel.

| | |
|---|---|
| **Pencil**, **Pixel eraser** | 1 to 128 pixels, square or round. **Pixel-perfect** leaves out the doubled corners of a thin line. The right button picks a colour, as everywhere |
| **Pixel fill** | An area, or with **Contiguous** off every pixel of its colour |
| **Pixel line**, **box**, **oval** | Shown as you drag. Shift gives a line steps of one length, and a box or an oval equal sides |
| **Dither** | A gradient of whole colours broken up into a pattern: to the background colour, into nothing, or through the ramp |
| **Shade** | Moves the colours you paint over one step along the **Ramp**, or a step lighter or darker. Shift goes the other way. Each stroke moves a pixel once |
| **Recolour** | Changes the colour you press on into the foreground colour, and touches nothing else |
| **Place tiles** | See below |

Pencil, fill and shapes can go through a **pattern** (checks, lines and
other dithers) instead of solid. **Ctrl+`B`** makes the selection the pencil's
tip. **Symmetry** works here as it does for brushes. The ramp is made in the
Shade tool's options: colour by colour, as shades of the one in hand, or of a
small palette.

**Repeat Canvas Across** and **Down**, in the **Pixel** menu too, work with these
tools as they do with brushes. **Outline** draws a line round what is on
the layer, or on its outermost pixels. **Palette From Image** collects the
colours in use, and **Reduce Colours…** brings an image down to a palette, or
to its own best few colours, with or without dithering, and shows that on the
image before you settle for it.

### Animation

The timeline under the canvas has a column for each frame and a row for each
layer, and shows in pixel mode and for any image with more than one frame
(Ctrl+`T` hides it). **+ Frame** adds a copy of the current frame, **+ Empty**
one with nothing on it; click a number to go to a frame, Shift+click to pick
several, and right-click for the rest. A full dot is a picture, a ring an
empty one, and pictures that are joined are one picture shown in several
frames: change it in one and it changes in all.

- **Layer Stays the Same in Every Frame** is for backgrounds. Layers of
  shapes always do; so do names, opacity, blend modes and masks.
- **Onion skin** lets the frames before and after show through, in red and
  blue, wherever they differ from the current one.
- **Tag…** names a run of frames, such as *walk*, and says whether it plays
  forward, backward or to and fro. **By tag** plays only the one you are in.
- `/` plays and stops, `,` and `.` step. Anything that changes the image stops
  the animation, on the frame it was started from.
- **Cut Sheet Into Frames…** turns a sprite sheet into an animation, **Add
  Images as Frames…** adds numbered pictures, or the frames of a GIF.

**Add Sound…** (or dropping a file on the window) hangs a sound on the current
frame: a voice, music, a footstep. WAV, Ogg Vorbis, MP3, FLAC, M4A and AIFF will
do. Each has a row under the layers that shows its waveform over the frames it
is heard in. Drag it to have it start with another frame; click it for its
volume, to leave out its beginning, or to add as many frames as it goes on
for. It is heard when the animation plays, in step with it and round and
round if that is how it goes, and a frame's worth of it when you turn to a
frame by hand, which is how to find the syllable a mouth has to be drawn for.
What plays backward is silent. The sounds are kept in `.ora` files; the other
kinds have no place for them.

**Export Animation…** writes an animated GIF, a WebM video, a sprite sheet or a picture for
each frame, at up to 32 times the size, of everything or of one tag. A
sheet gets a `.json` file beside it with each frame's place and time and the
tags, laid out the way Aseprite does it, which most game engines read.

### Images that keep to a palette

**Pixel ▸ Keep to a Palette…** brings an image down to a set of colours and
holds it to them from then on: whatever paints on it, with any tool, what stays
is the nearest colour of its palette. The palette stands above the others in
the colour panel. Tick **Recolour** there, and picking a colour changes the
swatch clicked last, and with it everything painted in it.

Such a palette can have **variants**: the same swatches in other colours, for a
second player, for dusk, for a seasonal version. **Edit ▸ Add a Variant**
starts one; pick it from the list and the whole image shows in it. PNG files of
such images are written with the palette, in its order. **Pixel ▸ Back to Full
Colour** lets go of it.

### Tilemaps

A tilemap layer is built from tiles: small pictures on a grid, each used as
often as you like. **New Tilemap Layer…** asks for their size; **Make Tilemap
of Layer…** cuts up what is there and finds the tiles that repeat, mirrored
and turned ones too.

The grid can be of boxes, of diamonds for **isometric** ground, or of
**hexagons**, standing on a point or lying on a side. Tiles may be taller than
their cell, by as much as you say: walls and trees then stand on it and hide
what is behind them. Painting and filling keep to the cells' real shapes.

Paint on such a layer with any tool, in any tab, and the tiles follow. The
**Tiles** panel says how: what you paint **makes new tiles**, reusing any that
are alike, or **changes the tile everywhere** it is used. **Place tiles** lays
those you pick in the panel, one or a block of them, by the stroke, in boxes
or as a fill; `Alt` takes them up from the image, and Shift+`X`, `Y` and `Z`
mirror, flip and turn them. Every frame of an animation can have a map of its
own over the same tiles.

**Terrains** are tiles that choose themselves. Paint with one (**Terrain** among
the modes of **Place tiles**) and each cell gets the tile that joins up with its
neighbours, which change to suit. **New** beside **Terrains** makes all 47 tiles
of one out of a single tile or out of five you have drawn, to be gone over by
hand afterwards; for tiles made elsewhere, mark on each which sides and corners
it joins. Diamonds work as boxes do, and blocks that are taller than their cells
keep their walls; hexagons join at sides alone, which makes 64 tiles out of one
or four.

**Grounds** are for several kinds of land that go over into each other, such as
grass into sand and sand into water. Pick a tile that is all grass, one that is
all sand and so on, up to four of them (two on hexagons), and **New ▸ Ground of
the Picked Tiles** makes every tile in which they meet, with smooth edges, rough
ones, or a line in the foreground colour between. Then click a kind in the list
and paint it: the tiles round it change to suit, and where two kinds have no
tile in common, one that goes with both comes between. For tiles made elsewhere,
start with **Empty Ground** and mark on each what lies at its corners and sides.

Tilesets come in and go out as pictures, and **Pixel ▸ Export Tilemap for
Tiled…** writes a `.tmj` map with its tiles beside it, terrains and grounds
included.
Tiled's own maps, `.tmx` and `.tmj`, open like any image, with their tilesets,
groups and picture layers; what has no place here, such as objects, is named
when it is left out.

## Colours

Click the foreground or background chip to choose which one the picker edits.
The list above the picking area changes its shape:

| Selector | What you pick on |
|---|---|
| HSV square | Saturation across and value up, over a strip of hues |
| HSL square | Saturation across and lightness up — white along the top |
| OKLCH square | Chroma across and lightness up for one hue; only the colours there are to pick are drawn, so you see how far each hue goes |
| HSV triangle | A ring of hues round a triangle from the pure hue to white and black |
| HSV wheel | Hue round a disc, saturation outwards, over a strip for value |
| OKLCH wheel | Hue round a disc, chroma outwards, at one lightness — every colour on it looks equally light |
| Sliders only | No picking area |

Under it, the tabs **RGB · HSV · HSL · LCH · CMYK** choose which numbers the
sliders show. Each slider's strip is coloured with what dragging it would give,
and the number beside it can be dragged or typed. Any selector works with any
set of sliders.

**The mixing pad.** **Window ▸ Mixing Pad** is a surface to try and mix colours
on beside the picture. **Paint** lays the colour in hand on it, **Mix** works
what lies there into each other, **Clean** wipes it off, and a click with **Take
Up**, or with Alt or the right button at any time, makes the colour there the
one to paint with. Colours mix on it like paint, and it is there as you left it
the next time.

**Colours that go together.** The window of that name, under **Window**, takes the
colour in hand and shows what goes with it: the one opposite, its neighbours,
or three or four spread round the wheel, each with a lighter and a darker one.
The wheel has steps that look equally large, or is the painters' with red
across from green. Below are the colour from dark to light, from grey to vivid,
and on its way into the background colour. A click takes one up and a right click
makes it the background; the rest stay until the colour is changed elsewhere.
**Colours of the Image** finds the few that say most of what the image looks like,
small ones that stand out among them. Either lot can be made a palette.

OKLCH is the one to reach for when a colour should get lighter or change hue
without drifting: equal steps look equal, which HSV and HSL only pretend to.
Asking for more chroma than there is gives the most vivid colour there
is at that lightness and hue. CMYK is plain ink arithmetic for people who
think in inks, not a print profile.

Each colour remembers what its numbers were in every model, so a hue survives
a trip through grey or black, and a mix typed in as CMYK or OKLCH stays as
typed.

In an image that is not sRGB, all of this counts in that image's own numbers,
so the pickers reach every colour it can hold (see Colour spaces). OKLCH is
then worked out as though those numbers were sRGB's: still even to the eye,
though its figures are no longer the published ones.

### Palettes

Below the picker are the colours used lately and a **palette**: click a swatch
for the foreground colour, right-click for the background. Specks' own palette
is always there; **Edit** beside its name makes palettes of your own.

- **New Palette** starts an empty one, **Duplicate** copies the one showing —
  the way to get a version of Specks' palette you can change.
- In a palette of your own, **+** adds the foreground colour, **−** removes
  the swatch last clicked, and **Set** changes that swatch to the foreground
  colour.
- **Import…** reads the palettes of GIMP (`.gpl`), Krita (`.kpl`), Adobe's
  programs (`.ase`, `.aco`, `.act`, and colour books, `.acb`), Procreate
  (`.swatches`), Paint.NET, JASC's and Windows' (`.pal`), SwatchBooker, Scribus
  and office programs, a text file with one hex colour to a line, and a
  picture of few colours, each of which becomes a swatch: these are the ways
  palette collections hand them out. Inks and Lab colours become what they look
  like. A palette dropped on the program is taken in as well.
- **Export…** writes one. The ending says for which program: `.gpl`, `.ase`,
  `.aco`, `.act` (up to 256 colours), `.swatches`, `.pal`, `.hex`, or `.txt` for
  Paint.NET.

Your palettes are kept in the settings file.

## Keys

These are the keys things start out on. **Edit ▸ Keyboard Shortcuts…** lists
every command and tool with its keys: click one and press the new key, use
**+** to give a command a second key, right-click a key to remove it. A key
that was in use moves to its new job, and the window says who lost it. Menus
and tool tips always show the keys as they are now. Only Ctrl+X / C / V stay
put (the system turns them into cut, copy and paste before Specks sees them),
and mouse and pen gestures are fixed.

**Ctrl+K** finds anything by a part of its name: type `motion`, `resize` or
`bristle`, pick with the arrow keys and press Enter. It knows every command,
tool, filter, adjustment layer and brush and the files opened lately, tells the
key that each is on, puts what you used last first, and answers to many names
that other programs have for things, such as `marquee` or `grayscale`.

| | |
|---|---|
| `B` `E` | Brush, eraser |
| `I` `G` `N` | Colour picker, fill, gradient |
| `L` `R` `O` | Line, rectangle, ellipse — drawn with the current brush and shown as you drag; Shift constrains, and “From centre” is in the tool bar |
| `S` `C` `F` `W` | Select box, oval, lasso, magic wand |
| `V` `T` `H` | Move the selection (or the whole layer), transform it, pan |
| `A` | Text: click to write, click a text to change it, click by a path to write along it |
| `Q` `K` `P` `U` `Y` | The Vector tab: arrange shapes, edit nodes, pen, shape box, shape oval |
| Shift+`S`, Shift+`U` | Shape star; divide shapes along a line |
| `Enter`, Backspace, `Esc` | Finish the path the pen is drawing, take its last node back, give it up |
| Arrow keys | Nudge the picked shape or node, or slide a text along its path; ten pixels with Shift |
| Double-click a text (Arrange) | Take it up with the Text tool |
| `[` `]` | Smaller, larger brush |
| `` ` `` | Pixel mode on or off; there, the tools' keys give the pixel tools |
| `/` `,` `.` | Play or stop; previous, next frame. Shift+`,` `.`: first, last |
| Ctrl+`.`, Ctrl+Shift+`.` | New frame, new empty frame |
| Ctrl+`T`, Ctrl+`B` | The timeline; the selection as the pencil's tip |
| Shift+`X` `Y` `Z` | Mirror, flip, turn the tiles in hand |
| `X` `D` | Swap colours, black and white |
| Alt+click | Pick a colour while painting |
| Right-click | Pick a colour with any tool |
| Shift+click | Straight line from the end of the last stroke; hold Shift to see it first |
| Shift, Alt when starting a selection | Add to it, take away from it; both together intersect |
| Shift, Alt while dragging a selection | Square or circle, from the centre |
| Ctrl+`A`, Ctrl+`D`, Ctrl+`I` | Select all, deselect, invert the selection |
| Ctrl+`X` `C` `V` | Cut, copy, paste as a new layer |
| Ctrl+click | Set the clone brush's source |
| `Enter`, `Esc` | Keep, or give up, what the transform tool has done |
| Ctrl+`Enter`, `Esc` | Keep, or give up, the text being typed |
| Ctrl+`B` `I` `U` while typing | Bold, sloped, underlined |
| `Esc` | Abandon the stroke in progress |
| Space+drag, middle-drag | Pan |
| Wheel, Ctrl+Space+drag | Zoom |
| Shift+Space+drag | Rotate the view |
| Two fingers (touch) | Pan, zoom and rotate |
| Tap with two fingers, with three (touch) | Undo, redo (**Edit ▸ Tablet Settings** turns it off) |
| `+` `−` `1` `0` | Zoom in, out, actual pixels, fit |
| `4` `5` `6` | Rotate the view left, reset, right |
| `M` | Mirror the view |
| `Tab` | Hide or show the panels |
| Ctrl+`N` `O` `S` `W` `Q` | New, open, save, close, quit |
| Ctrl+Shift+`S` | Save as |
| Ctrl+`Z`, Ctrl+Shift+`Z` | Undo, redo |
| Ctrl+Shift+`N`, Ctrl+`J`, Ctrl+`E` | New layer, duplicate layer, merge down |
| Ctrl+`G`, Ctrl+Shift+`G` | Group the layer, ungroup |
| Ctrl+`\` | Paint on the layer's mask, or on the layer again |
| Ctrl+`U`, Ctrl+`L`, Ctrl+Shift+`I` | Hue and saturation, levels, invert colours |
| Ctrl+`F` | Repeat the last filter |
| `Del`, Shift+Backspace | Clear, fill — the selection if there is one, otherwise the layer |

## How Specks looks

**Edit ▸ Interface…** makes the panels and menus dark, light, or a middle grey
beside which colours are easiest to judge, or leaves that to the system. It also
sets how large everything in them is, from 75% to 200%; images stay the size
they are. What is round an image goes with the panels unless it is given a grey
of its own, as what surrounds a picture changes how light it looks.

## Settings

Specks keeps one file, written a moment after something in it changes:

| | |
|---|---|
| Linux | `$XDG_CONFIG_HOME/specks/settings.json`, usually `~/.config/specks/settings.json` |
| Windows | `%APPDATA%\specks\settings.json` |
| macOS | `~/Library/Application Support/specks/settings.json` |

It holds the keyboard shortcuts you changed, the brush and eraser as you left
them, the colours and recent colours, your
palettes, which colour picker and sliders you use, what new images are called, the tool options, the tablet's pressure
curve and button assignments, how the interface looks, your recorded steps, the recently used files (**File ▸ Open
Recent**), and how the window was left: its size, whether it was maximised,
which panels were showing, how tall the layer list and the timeline were, and whether image
windows fill the work area. On Linux under X11 the window also comes back
where it was; elsewhere the system places it. It is plain JSON and safe to edit or delete; a part Specks cannot
make sense of is ignored rather than taking the rest with it. Your brushes and
the sets you added are files of their own in a folder `brushes` beside it.

### If it crashes

Files are written beside the one they replace and take its place only once they
are complete, so a crash, a full disk or a power cut while saving leaves the
previous version. Saving happens in the background: you can go on painting, and
the star by the name goes when what you have on screen is what the file holds.

Every two minutes a copy of each image with unsaved changes is put aside (in
`~/.local/state/specks/recovery` on Linux, `%LOCALAPPDATA%\specks\recovery` on
Windows and beside the settings on macOS). If Specks ends without having closed
them, the next one to start offers them back. **File ▸ Recovery Copies** sets how
often, or switches it off; with `--no-settings` no copies are kept.

Until 2027 the program was called Daub. Images saved by it open as they always
did, and its settings (in a `daub` folder beside the one above) are taken over
the first time Specks starts.

## Colour spaces

Every image is in one RGB colour space, which says what its numbers mean. It
is shown in the status bar; clicking it there, or **Image ▸ Colour Space…**,
changes it. **File ▸ New** offers the same choice for a new image.

| Space | For |
|---|---|
| sRGB | The web, and most screens and files. The default |
| Display P3 | Recent phones and laptops: more saturated reds and greens |
| Adobe RGB (1998) | Photography and print work: more greens and cyans |
| Rec. 2020 | Ultra-high-definition video |
| ProPhoto RGB | Photographs that will be converted later; wider than any screen |
| sRGB (linear light) | sRGB's colours with numbers proportional to light, so brushes, blending and blurring mix the way light does |

Changing the space is one of two different things:

- **Convert** keeps how the image looks and changes its numbers. Going to a
  smaller space, colours it cannot hold become the nearest it can. Layers are
  converted one at a time, so where layers with blend modes or partial
  opacity overlap, the result can shift slightly; flatten first if that
  matters.
- **Assign** keeps the numbers and changes how the image looks. This is for
  an image that came without a profile, or with the wrong one.

Both are single undo steps. The dialog also reads any `.icc` / `.icm` file
with an RGB profile that can be converted both to and from.

Opening a file takes its embedded ICC profile as the image's space (a profile
that amounts to sRGB or one of the others above is recognised as such, however
it was written). Saving puts the profile back:

| Saved as | An image that is not in sRGB goes out as |
|---|---|
| PNG, TIFF | 16 bits per channel with its profile |
| JPEG, WebP | 8 bits with its profile; linear-light images are converted to sRGB instead, since 8 bits cannot hold them without banding |
| OpenRaster | every layer at 16 bits with the profile; the merged preview inside is sRGB |
| BMP, TGA, GIF, QOI | converted to sRGB, as these have no place for a profile |

sRGB images are written with no profile, at 8 bits per channel unless they
are set to keep 16 (see Files).

What to know about it:

- The colour pickers work in the space of the image in front. Their squares,
  wheels, sliders and the hex box count in that image's numbers, so `#ff0000`
  in a Display P3 image is Display P3's red, which sRGB has not got; a small
  “in Display P3” under the picker says so whenever it is not sRGB. (For a
  linear-light image they count as sRGB does, since nobody picks colours by
  amounts of light.)
- The colours you paint with are colours, not numbers: bring another image
  to the front and the same foreground colour is painted there as the same
  colour, the picker showing it in the new image's numbers. An image that
  has not got the colour is given the nearest it has. The eyedropper picks
  up wide colours as they are.
- Swatches, palette files and the settings file hold colours as sRGB hex, so
  a colour beyond sRGB is clipped once it is put in a palette, and the
  foreground and background colours come back clipped after a restart.
- Copy and paste between images of different spaces converts the pixels;
  other programs are handed sRGB.
- Profiles that are not RGB (grey, CMYK) and device-only profiles are not
  painted in: the pixels are converted on opening, with a notice. Greys and a
  device's colours go to sRGB, and inks and Lab to Adobe RGB, which has most of
  what can be printed (see [For print](#for-print)).

### The screen

On Windows, macOS and X11 Specks asks the system for the colour profile of the
screen that its window is on, and asks again when the window is moved or comes
to the front. Without an answer it takes the screen to be sRGB; so it does on
Wayland, where the desktop itself converts from sRGB to what the screen shows.
**View ▸ Screen Colours…** shows what the system said, and can be told
otherwise: sRGB, Display P3, Adobe RGB, Rec. 2020, or an ICC profile from a
file. The choice is remembered.

Images, the pickers, the foreground and background colours and the swatches
are then converted to the screen's space instead of to sRGB, so on a
wide-gamut screen a Display P3 image shows its own reds rather than sRGB's.
Colours the screen has not got are still shown as the nearest it has. The
rest of the window is left alone, including gradient strips and brush
previews. If something else converts the window's colours for the screen as
well, they come out too dull, and sRGB is the choice to make. Set to a space
the screen does not have, everything looks too dull or too vivid, but nothing
in an image or a file changes.

### Proofs

**View ▸ Proof Colours** shows images as a printer or another screen would
show them, before anything is printed. What to imitate is set in **View ▸
Proof Setup…**: offset printing on coated or uncoated paper or a newspaper,
which Specks knows by itself (FOGRA39 and 47, GRACoL, IFRA26); one of the
screens there; or any printer by its ICC profile, in CMYK, RGB or grey, picked
from those installed or read from a file. Print shops give out the profile of
their paper and ink.

- Colours the printer has not got either **become the nearest it has**, with
  all others left as they are, or **push the others closer together**, which
  keeps them apart from each other; the latter is up to the profile. (They are
  the relative colorimetric intent with black point compensation, and the
  perceptual one.)
- **Show them in grey, to find them** marks those colours instead.
- **Show the paper's white and the ink's black** is for holding the print next
  to the screen: the image turns paler, as the paper is not as white as the
  screen nor the ink as black.

Only what is seen of the images changes, not the images, the pickers or what
is saved; the status bar says so for as long as it is on. It is off again
after a restart, with the setup kept.

### For print

Images are painted in red, green and blue, and pictures in the inks of a press
are turned into that and back:

- **CMYK and Lab files open** — Photoshop's with all their layers, TIFF and
  JPEG — by the profile in them. One without is taken to be for offset
  printing on coated paper. They become Adobe RGB, and a notice says so.
- **File ▸ Save for Print…** writes the flattened image on white in the inks of
  a press, with its profile: as a **PDF** of one page, made to the rules of
  PDF/X-1a that printers ask for, or as a **TIFF** or **Photoshop** file. It
  asks for the press (the same choice as for a proof), how many pixels go to
  an inch, and, for a PDF, for the bleed: how much of the image's edge is cut
  off after printing. Colours the press has not got become the nearest it has,
  or push the others closer together.

Show the proof first to see what comes of it. What is painted is not kept in
inks, so a page to be printed in black ink alone, such as one of small text,
comes back with a little of the others in it.

## Files

Saving picks the format from the file name. `.ora` keeps everything, `.psd` and
`.svg` keep layers as well as they can (see below), and the other formats save
the flattened picture (JPEG on a white background); Specks says so when something
was dropped. `.ora` and `.gif` keep the frames of an
animation; anything else holds the one showing, so Save asks for a name rather
than write that over a sheet or an animation. Animated GIF, WebP and PNG files
open with all their frames. Closing an image or quitting with unsaved
changes asks first.

An image that has never been saved is called by the day it was made,
`2027-03-09-Untitled`, and that is the name saving suggests. **Edit ▸ Names of
New Images…** changes the pattern: `YYYY`, `YY`, `MM`, `DD`, `HH`, `mm` and
`ss` stand for the date and time, `#` for a number (`###` for one of at least
three digits), and anything else is kept as it is. The pattern to begin with is
`YYYY-MM-DD-Untitled`. A name that is taken, by an open image or a file saved
lately, gets the next free number.

Specks paints with 16 bits to each channel, and files get 8 unless the image
says otherwise: tick **Image ▸ 16 Bits per Channel in Files** and its PNG,
TIFF and OpenRaster files keep all 16 — for gradients that must not band,
and for pictures that will be adjusted further elsewhere. The other formats
hold 8 either way, and saving says so. A file that arrives with 16 bits is
set to keep them; a new image starts the way the **New Image** window was
last set; the status bar shows *16-bit* when it is on. It is a step like
any other, so it can be undone. Images outside sRGB always keep 16 bits
where the file can hold them (see Colour spaces).

Groups are OpenRaster's own stacks, so they open as groups in other
programs and theirs open as groups here. OpenRaster has no masks: Specks
keeps them in the file in a way only Specks reads, so another program shows
those layers unmasked — though the flattened picture every `.ora` carries
is right.

OpenRaster has no shapes either. A layer of shapes is saved as the paint it
shows, which is what other programs open, with the shapes beside it for Specks
to read back; saved as anything else, shapes are flattened with the rest.
Text among the shapes is saved with the name of its font. On a computer
without that font the layer looks as it was saved until something on it is
changed; from then on that text is set in Specks' own font.

Frames, tags, tilesets, maps, palettes, adjustments and clipping are kept beside
the layers in the same way: Specks reads them back, and another program opens
the frame that was showing.

### Files of other programs

What is opened from one of these starts as a new image without a file, so that
saving asks where to and never writes over an original that held more than
Specks understood. Whatever could not be taken over is listed when the file
opens, and when one is saved.

| | Opened | Saved |
|---|---|---|
| **Photoshop** (`.psd`, and `.psb` to open) | Layers, groups, masks, clipping, blend modes, 8 and 16 bits, grey and indexed images, the colour profile. Adjustment layers as such: exactly for levels, curves, hue, invert, posterise, threshold, selective colour, black and white and channel mixers; nearly, and it says so, for colour balance, exposure, vibrance, photo filters, tints, brightness and contrast. Layer effects: shadows, glows, outlines, satin, bevels, and colours, gradients and patterns over a layer and as its outline, with their contours, textures and noise. Text comes as text, with its fonts, sizes, colours and box, and shapes as shapes, with flat and gradient fills and their outlines. Both keep the picture that is in the file until they are changed, which matters where a font is missing: it is named. Bent text and text along a path come as paint. CMYK and Lab images become RGB. Not 32 bits | The same, adjustment layers included; brightness and contrast goes as the curve that does the same, and screentones and the colours of another picture are left out. A layer with one text or one shape on it goes as that; one with several, with a brushed outline or a repeating picture as its fill goes as paint. Layers in grain modes go in Linear Light, with colours that come to the same |
| **SVG** | Paths, boxes, ovals, lines, text (across or downwards), pictures inside the file, style sheets, and Inkscape's layers, as layers of shapes that can be worked on, gradients, dashes and groups included. Patterns become pictures that repeat; filters, masks and clipping are left out. One that is so many millimetres or inches large opens at 300 pixels per inch, or as fine as its own numbers | Shapes as paths, text as outlines, painted layers as pictures inside the file; layers as Inkscape's, with their opacity, blend modes and masks, and the size on paper if the image has one. Brushed outlines go as plain ones, and conical gradients, which drawings have not, as one colour |
| **Tiled** (`.tmx`, `.tmj`) | Layers of tiles as tilemaps, on every kind of grid, endless maps too, with tilesets in files of their own or made of single pictures, terrains and grounds of several kinds, groups, picture layers. Slantwise isometric maps become staggered ones, which look the same. Objects, tints and moving tiles are left out | Tilemap layers, as `.tmj`, by **Pixel ▸ Export Tilemap for Tiled…** |
| **Krita** (`.kra`, `.krz`) | Layers and groups, pass-through ones too, with their blend modes, labels, locks and masks, and straight guides; what inherits alpha is clipped, in a group of its own where several layers lie below it. Shapes as shapes, clone layers as the picture they show, fills with a colour or a pattern, layer effects, kept selections, and animations with the time each frame is shown. Filter layers and filter masks stay filters that can be changed: levels, curves, hue and saturation, colour balance, greys, posterise, threshold, invert, blurs, sharpening, high pass and pixels; the others are left out, and it says so. All colour spaces and depths, but inks and Lab become RGB, and more than 16 bits become 16. Ways of blending that are not here become normal. Masks that transform or colour, and layers that show another file, are left out or empty | For Krita 5, looking there as it does here: layers and groups with their blend modes, labels, locks and masks, every frame of an animation at its time, 8 and 16 bits, the colour profile, straight guides, kept selections and the size on paper. Shapes stay shapes, but text goes as the outlines of its letters. Adjustment layers and filters that stay on a layer stay so where Krita has the same: invert, levels, curves, brightness and contrast (as a curve), hue and saturation, colour balance, greys, posterise, blurs, sharpening, high pass and pixels. Shadows, glows, outlines and overlays stay layer effects, and look a little different there. All else goes as the paint that it comes to; what is clipped is in a group with its base. Krita's own `--export` command draws no shapes, whoever wrote the file |
| **GIMP** (`.xcf`, `.xcf.gz`) | Files of every version, up to GIMP 3's. Layers and groups, pass-through ones too, with their blend modes, labels, locks and masks, guides, saved selections, indexed images with their palette, and all depths and profiles, of which more than 16 bits become 16. Text comes as text, and keeps the picture that is in the file until it is changed. Of GIMP 3's filters that stay on a layer or a group: levels, curves, hue and saturation, colour balance, brightness and contrast, greys, posterise, threshold, invert, exposure, blurs, sharpening, high pass and pixels; a drop shadow becomes an effect of its layer. Since 2.10 GIMP mixes colours as light where layers are see-through: if that would be seen, the image is put in a linear-light colour space, and it says so. Hue, colour, soft light and the like only come near; paths and other filters are left out | For GIMP 2.10 and later, looking there as it does here: layers and groups with their blend modes, labels, locks and masks, 8 and 16 bits, the colour profile, straight guides, kept selections, the palette where every colour is in it, and the size on paper. A text goes as text, unless it is turned, upright or along a path. What is clipped is in a group with its base. Adjustment layers go as the colours that they make of what is below them now, and filters and effects of layers as part of their paint; tiles and shapes go as paint, and of an animation only the frame that is shown. Hue, colour, soft light and the like only come near |
| **Aseprite** (`.aseprite`, `.ase`) | Frames and their times, tags, layers, groups, linked pictures, tilemaps, and indexed images with their palette. Reference layers and slices are left out | — |

A shape of several lines, such as a letter or a ring, comes from an SVG as one
object that can be moved, scaled and recoloured. **Take apart** makes a shape of
each of its lines, whose nodes can then be worked on.

Text can be made shapes too: **To shapes**, while it is picked with *Arrange*,
turns its letters, and the balloon round them, into paths with few nodes that
lie where the letters lay. What they say can no longer be changed then.

**To shape**, next to the settings of an outline, makes a shape of it, with nodes
along both of its sides, dashes, ends and corners and all. If the shape is filled
as well, that stays, under the new one.

**Smooth** has two sliders for the paths that are picked, and the image shows what
comes of them. **Fewer nodes** says how far a line may be from where it was; the
further, the fewer it needs, while corners stay. **Round corners** makes arcs of
the corners, as far as there is room. New boxes and stars can have round corners
from the start: **Round** in the tool bar.

### Shapes from pixels

**Layer ▸ Make Shapes of Layer…** follows what is painted and makes shapes of it,
on a layer of their own above; the image shows what will come of it.

- **Areas of colour** brings the picture down to a few colours and makes one shape
  of each. The largest lies at the bottom and goes on beneath the others, so
  that no gap shows between them.
- **Dark lines** makes one shape, in the foreground colour, of everything darker
  than a grey that you choose: ink on paper, or a scanned signature.

The new layer is masked and blended like the old one, and in an animation has
shapes in every frame.

Where an edge is soft, its colours say where it runs to a part of a pixel; where
pixels are there wholly or not at all, the steps are smoothed out. **Smooth** is
how much may be left out of an outline: more of it makes fewer nodes. **Corners**
is how readily a bend is a corner, and areas smaller than **Leave out** go to
what is round them. Drawings, logos and lettering come out best. A photograph
becomes a great many nodes: take few colours, and leave out more.

**Select ▸ Make a Shape of It** makes a shape of the selection, filled with the
foreground colour, on the layer of shapes in hand or else on a new one.
**Select ▸ Paint Along Its Edge** goes round the selection once with the brush in
hand, half of it inside and half outside; with the eraser in hand it rubs out.

## How the code is laid out

```
src/
  main.rs          command line, window set-up
  batch.rs         work without a window
  color.rs         pixel formats, colour models (HSV, HSL, OKLCH, CMYK), RNG
  colorspace.rs    document colour spaces: ICC profiles and conversions (via moxcms)
  device.rs        printers and screens by their profiles, and the way to and from them
  proof.rs         showing images as a printer or another screen would
  seen.rs          showing them in greys, or as the colour-blind see them
  print.rs         files in the inks of a press: PDF, TIFF, PSD
  inks.rs          opening pictures in CMYK, Lab and a profile's greys
  monitor.rs       the screen's colour profile, as the system has it
  tiles.rs         sparse copy-on-write tile layers (64×64, 16-bit premultiplied)
  blend.rs         blend modes
  crop.rs          the frame an image is cropped to, and setting it straight
  quickmask.rs     painting the selection
  range.rs         selecting by colour
  composite.rs     layer stack → display pixels at any level of detail
  live.rs          filters that stay on a layer or a group
  looks.rs         layer effects: shadows, glows, outlines
  veil.rs          gradients and pictures laid over a layer
  relief.rs        bevels: a slope and the light on it
  document.rs      layers, undo history, damage tracking, image operations
  screentone.rs    tones as dots and lines
  harmony.rs       colours that go with a colour, and the main ones of a picture
  noise.rs         taking out grain, and the paper of scanned pages
  likeness.rs      the colours of one picture for another
  selection.rs     selection masks: shapes, combining, feathering, outlines
  brush/           brush model, tips, what moves them, stroke path smoothing, help
                   for the hand, the engines, presets, sets and their files;
                   sheets and what is simulated on them: stick, hairs,
                   water, nib; wet: what is still wet when the pen is
                   lifted; ridges: how high thick paint stands
  curve.rs         curves through points, for brushes and adjustments
  krita.rs         reading Krita's brushes
  abr.rs           reading Photoshop's
  procreate.rs     reading Procreate's
  gimp.rs          reading GIMP's brushes and patterns
  filename.rs      what new images are called: the pattern and the date in it
  fill.rs          the fill tool: areas, gaps in lines, going under them
  kept.rs          selections kept by name
  pigment.rs       mixing colours as paint does
  layers.rs        picking several rows, and moving, grouping and merging them
  indexed.rs       images that keep to a palette, and its variants
  pixel.rs         painting whole pixels: strokes, patterns, ramps, outlines, reducing colours
  anim.rs          frames, what each layer has in them, tags
  sound.rs         sounds on the timeline: reading, mixing and playing them
  tilemap.rs       tilesets and maps, and keeping them in step with the paint
  tally.rs         how much of a picture is how light, for the histogram
  terrain.rs       tiles that choose themselves to join up
  ground.rs        tiles in which several kinds of ground meet
  gradient.rs      gradient fills
  lineup.rs        lining up what is moved with what is not
  rulers.rs        lines to draw by: guides, vanishing points, ovals
  symmetry.rs      mirror lines and turns for painting in several places at once
  text/            the system's fonts, what a text says and how its parts look, setting it
                   in lines: shaping, directions, wrapping; its outlines, where the caret goes
  vector/          shapes that stay shapes: paths, text, matrices; their paint, gradients,
                   patterns, dashes and brushes; the rasteriser; adding, cutting, dividing and joining;
                   several at once; balloons round text
  filters.rs       filters and colour adjustments
  haste.rs         drafts of filters while their sliders are pulled, and the work beside
  blurs.rs         motion, radial and lens blur, median, high pass, clouds
  tones.rs         curves and gradient maps
  timelapse.rs     recording how an image is painted, and cutting that to length
  video/           VP8 in WebM files, written and read
  mixing.rs        colour balance, selective colour, the channel mixer
  paper.rs         how large an image is on paper, and where files say so
  photo.rs         exposure, vibrance, black and white, photo filters
  resample.rs      scaling layers; placing pixels at another size and angle
  colouring.rs     colouring line art from a few dabs
  comic.rs         pages of comics: panels, and a folder for each
  copy.rs          flattened copies to send, and how they look
  routine.rs       recorded steps, and doing them to images and files
  mend.rs          filling a hole from what is around it
  even.rs          evening out steps in tone between its pieces
  mesh.rs          bending a block of pixels by a mesh of points
  trace.rs         shapes made of pixels: outlines followed and fitted with curves
  livewire.rs      lines that find their way along edges, for the lasso
  tools.rs         tools, shape construction, selection areas
  palette.rs       palettes, and those that are text
  swatches.rs      the palettes of other programs
  ramps.rs         the gradients of other programs
  keymap.rs        what keys can do, the default keys, the user's changes
  settings.rs      the settings file
  io.rs            flat image formats and OpenRaster, with their colour profiles
  adobe.rs         what Photoshop's kinds of files have in common
  psd.rs           Photoshop's files
  psd_adjust.rs    its adjustment layers
  psd_looks.rs     its layer effects
  psd_shapes.rs    its shapes
  psd_text.rs      its text, and the notation that is written in
  stairs.rs        pixel art enlarged by its shapes
  svg.rs           SVG drawings
  aseprite.rs      reading Aseprite's files
  kra.rs           reading Krita's documents
  kra_write.rs     writing them
  xcf.rs           reading GIMP's documents
  xcf_write.rs     writing them
  plainer.rs       an image for programs whose layers can do less
  rows.rs          layers of another program's file while they are being read
  numbers.rs       colours as other programs write them, of any sort and width
  tiled.rs         maps of the Tiled editor, read and written
  base64.rs        bytes as letters, for pictures inside text files
  files.rs         replacing files whole or not at all
  recovery.rs      copies of unsaved work, for after a crash
  export.rs        animations, sprite sheets, tilesets and maps for other programs
  projection.rs    per-image GPU texture pyramid, refreshed only where pixels changed
  view.rs          view transform (pan / zoom / rotate / mirror) and canvas painting
  tablet/          pen back-ends: x11.rs (XInput2), octo.rs (Wayland, Windows),
                   macos.rs (AppKit);
                   wayland_tests.rs (the mock compositor), sim.rs (a scripted pen)
  app/             the egui application: canvas windows, panels, colour pickers,
                   dialogs, the transform, text, vector and pixel tools, the
                   timeline, the Tiles panel, reference windows, saving in the
                   background
vendor/octotablet/ the pen library for Wayland and Windows, with fixes (see VENDORED.md there)
```

To try the pen path without a tablet, build with `--features sim-pen` and set
`SPECKS_PEN_SCRIPT` to a script of pen movements; `src/tablet/sim.rs` describes
the format.

## Not there yet

- Moving or resizing the window with the pen on Wayland desktops where Specks
  draws its own title bar.
- Painting in inks as such, HDR, and telling a Wayland desktop that a window's
  colours go beyond sRGB.

## Licence

MIT ([LICENSE-MIT](LICENSE-MIT)) or Apache-2.0 ([LICENSE-APACHE](LICENSE-APACHE)),
at your option. What is given to the project goes under both, unless whoever
gives it says otherwise. The libraries in the program have licences of their
own, and the profiles in `assets/icc` are in the public domain; each download has them in `THIRD-PARTY.txt`.
