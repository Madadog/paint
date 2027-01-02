//! Specks — a paint program for pens and tablets, built on egui.

// No console window behind the app on Windows release builds.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod abr;
mod adobe;
mod anim;
mod app;
mod aseprite;
mod base64;
mod batch;
mod blend;
mod blurs;
mod brush;
mod color;
mod colorspace;
mod colouring;
mod comic;
mod composite;
mod copy;
mod crop;
mod curve;
mod device;
mod document;
mod even;
mod export;
mod filename;
mod files;
mod fill;
mod filters;
mod gimp;
mod gradient;
mod grid;
mod ground;
mod harmony;
mod haste;
mod indexed;
mod inks;
mod io;
mod kept;
mod keymap;
mod kra;
mod kra_write;
mod krita;
mod layers;
mod likeness;
mod lineup;
mod live;
mod livewire;
mod looks;
mod mend;
mod mesh;
mod mixing;
mod monitor;
mod noise;
mod numbers;
mod palette;
mod paper;
mod photo;
mod pigment;
mod pixel;
mod plainer;
mod print;
mod procreate;
mod projection;
mod proof;
mod psd;
mod psd_adjust;
mod psd_looks;
mod psd_shapes;
mod psd_text;
mod quickmask;
mod ramps;
mod range;
mod recovery;
mod relief;
mod resample;
mod routine;
mod rows;
mod rulers;
mod screentone;
mod seen;
mod selection;
mod settings;
mod sound;
mod stairs;
mod svg;
mod swatches;
mod symmetry;
mod tablet;
mod tally;
mod terrain;
mod text;
mod tiled;
mod tilemap;
mod tiles;
mod timelapse;
mod tones;
mod tools;
mod trace;
mod vector;
mod veil;
mod video;
mod view;
mod xcf;
mod xcf_write;

use eframe::egui;
use std::path::PathBuf;

const HELP: &str = "\
Specks — a paint program for pens and tablets

Usage: specks [OPTIONS] [FILES…]

Options:
      --renderer <wgpu|glow>  Graphics back-end (default: wgpu, falling back to glow)
      --no-tablet             Do not read the pen directly; use it as a mouse
      --simple-dialogs        Ask for file names in a plain box instead of the system dialog
      --settings <FILE>       Keep settings in this file instead of the usual place
      --no-settings           Start with the defaults and remember nothing
      --brush-sheet <PNG>     Render a sample of every brush preset to a file and exit
  -h, --help                  Show this help
  -V, --version               Show the version

Files may be PNG, JPEG, WebP, BMP, TGA, TIFF, GIF, QOI, layered OpenRaster (.ora),
Photoshop (.psd), Krita (.kra), GIMP (.xcf), SVG, Aseprite (.aseprite) or Tiled's maps (.tmx, .tmj).";

struct Cli {
    renderer: Option<eframe::Renderer>,
    tablet: tablet::BackendChoice,
    simple_dialogs: bool,
    settings: Option<PathBuf>,
    brush_sheet: Option<PathBuf>,
    /// Work to be done without a window.
    batch: Option<batch::Batch>,
    files: Vec<PathBuf>,
}

fn parse_args() -> Result<Cli, String> {
    let mut cli = Cli {
        renderer: None,
        tablet: tablet::BackendChoice::Auto,
        simple_dialogs: false,
        settings: settings::default_path(),
        brush_sheet: None,
        batch: None,
        files: Vec::new(),
    };
    let mut args = std::env::args_os().skip(1);
    let mut only_files = false;
    while let Some(arg) = args.next() {
        let text = arg.to_string_lossy();
        if only_files || !text.starts_with('-') || text == "-" {
            cli.files.push(PathBuf::from(arg));
            continue;
        }
        match text.as_ref() {
            "--" => only_files = true,
            "-h" | "--help" => {
                batch::speak();
                println!("{HELP}\n\n{}", batch::HELP);
                std::process::exit(0);
            }
            "-V" | "--version" => {
                batch::speak();
                println!("specks {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            "--no-tablet" => cli.tablet = tablet::BackendChoice::Off,
            "--simple-dialogs" => cli.simple_dialogs = true,
            "--settings" => cli.settings = Some(PathBuf::from(args.next().ok_or("--settings needs a file name")?)),
            "--no-settings" => cli.settings = None,
            "--renderer" => {
                let value = args.next().ok_or("--renderer needs a value: wgpu or glow")?;
                cli.renderer = Some(match value.to_string_lossy().as_ref() {
                    "wgpu" => eframe::Renderer::Wgpu,
                    "glow" | "gl" | "opengl" => eframe::Renderer::Glow,
                    other => return Err(format!("unknown renderer “{other}”: use wgpu or glow")),
                });
            }
            "--brush-sheet" => {
                cli.brush_sheet = Some(PathBuf::from(args.next().ok_or("--brush-sheet needs a file name")?));
            }
            other => {
                let mut batch = cli.batch.take().unwrap_or_default();
                if !batch.take(other, || args.next())? {
                    return Err(format!("unknown option “{other}”\n\n{HELP}\n\n{}", batch::HELP));
                }
                cli.batch = Some(batch);
            }
        }
    }
    Ok(cli)
}

fn brush_sheet(path: &PathBuf) -> Result<(), String> {
    let brushes = brush::presets::all();
    let started = std::time::Instant::now();
    let (pixels, w, h) = brush::preview::contact_sheet(&brushes, 420, 180, 4);
    image::save_buffer(path, &pixels, w, h, image::ColorType::Rgba8).map_err(|e| e.to_string())?;
    println!("{} brushes rendered in {:.2?} to {}", brushes.len(), started.elapsed(), path.display());
    Ok(())
}

fn run(renderer: eframe::Renderer, cli: &Cli, saved: &settings::Settings) -> eframe::Result {
    // The window opens the way it was left.
    let window = &saved.window;
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Specks")
        .with_app_id("specks")
        .with_icon(eframe::icon_data::from_png_bytes(include_bytes!("../packaging/specks.png")).unwrap_or_default())
        .with_inner_size(window.size)
        .with_min_inner_size(settings::MIN_WINDOW)
        .with_maximized(window.maximized)
        .with_drag_and_drop(true);
    // Its place too, where that cannot strand it: on Windows and macOS a
    // window asked back onto a screen that has since gone would be out of
    // reach, so there the system chooses. (Wayland never says where windows are.)
    if cfg!(all(unix, not(target_os = "macos")))
        && let Some(position) = window.position
    {
        viewport = viewport.with_position(position);
    }
    let options = eframe::NativeOptions { renderer, viewport, ..Default::default() };
    let app_options = app::Options {
        tablet: cli.tablet,
        simple_dialogs: cli.simple_dialogs,
        settings: cli.settings.clone(),
        saved: saved.clone(),
        files: cli.files.clone(),
    };
    eframe::run_native("specks", options, Box::new(move |cc| Ok(Box::new(app::App::new(cc, app_options)))))
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn,specks=info")).init();
    let cli = match parse_args() {
        Ok(cli) => cli,
        Err(e) => {
            batch::speak();
            eprintln!("specks: {e}");
            std::process::exit(2);
        }
    };
    if let Some(path) = &cli.brush_sheet {
        if let Err(e) = brush_sheet(path) {
            eprintln!("specks: cannot write {}: {e}", path.display());
            std::process::exit(1);
        }
        return;
    }

    let saved = cli.settings.as_deref().map(settings::Settings::load).unwrap_or_default();
    if let Some(batch) = &cli.batch {
        batch::speak();
        std::process::exit(match batch.run(&cli.files, &saved.steps) {
            Ok(0) => 0,
            Ok(_) => 1,
            Err(e) => {
                eprintln!("specks: {e}");
                2
            }
        });
    }
    let result = match cli.renderer {
        Some(renderer) => run(renderer, &cli, &saved),
        // wgpu covers Vulkan, Metal, DX12 and GL; if it cannot start at all
        // (very old or unusual drivers), plain OpenGL is worth a try.
        None => run(eframe::Renderer::Wgpu, &cli, &saved).or_else(|e| match e {
            // The window system itself gave up; another renderer cannot help.
            eframe::Error::WinitEventLoop(_) | eframe::Error::AppCreation(_) => Err(e),
            _ => {
                log::warn!("wgpu could not start ({e}); trying OpenGL");
                run(eframe::Renderer::Glow, &cli, &saved)
            }
        }),
    };
    match result {
        Ok(()) => {}
        Err(eframe::Error::WinitEventLoop(e)) => {
            eprintln!("specks: the connection to the display server failed: {e}");
            if matches!(cli.tablet, tablet::BackendChoice::Auto) {
                eprintln!("      If this happens with a tablet plugged in, `specks --no-tablet` starts without reading the pen directly.");
            }
            std::process::exit(1);
        }
        Err(e) => {
            eprintln!("specks: could not start the graphics system: {e}");
            std::process::exit(1);
        }
    }
}
