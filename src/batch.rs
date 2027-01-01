//! Work without a window: files turned into other kinds, made larger or
//! smaller and put through recorded steps, from the command line.

use crate::document::Document;
use crate::io;
use crate::resample::Filter;
use crate::routine::{Entry, Output, Routine, Size, Step};
use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};

pub const HELP: &str = "\
Without a window, to each of the files, or to those in a folder:
      --to <FORMAT>           Write it as png, jpg, webp, bmp, tga, tiff, gif, qoi, ora, psd or svg
      --do <STEPS>            Do recorded steps: a .specksteps file, or the name they have in
                              Specks. Can be given several times
      --size <SIZE>           Scale it, after the steps: 50%, 800x600, 800x (as wide), x600 (as
                              high) or 1200 (the longer side)
      --method <METHOD>       How: smooth, sharper, linear, nearest or shapes (default: smooth)
      --quality <1-100>       Of a JPEG (default: 92)
      --out <FOLDER>          Put the results there, not beside each file
      --ending <TEXT>         Put this at the end of each name
      --replace               Write over results that are there. Otherwise a number is added
      --info                  Only say what each file holds";

/// What the command line asks for.
#[derive(Debug, Default, PartialEq)]
pub struct Batch {
    format: Option<&'static str>,
    steps: Vec<OsString>,
    size: Option<Size>,
    method: Option<Filter>,
    quality: Option<u8>,
    folder: Option<PathBuf>,
    ending: String,
    replace: bool,
    info: bool,
}

impl Batch {
    /// Take an option, with what comes after it if it needs that. False if it
    /// is none of these.
    pub fn take(&mut self, option: &str, mut next: impl FnMut() -> Option<OsString>) -> Result<bool, String> {
        let mut value = |what: &str| next().ok_or(format!("{option} needs {what}"));
        let plain = |v: OsString| v.to_string_lossy().trim().to_lowercase();
        match option {
            "--to" => self.format = Some(format(&plain(value("a format, such as png")?))?),
            "--do" => self.steps.push(value("a file of steps, or the name of some")?),
            "--size" => {
                let text = plain(value("a size, such as 50% or 800x600")?);
                self.size = Some(size(&text).ok_or(format!("“{text}” is no size: use 50%, 800x600, 800x, x600 or 1200"))?);
            }
            "--method" => {
                self.method = Some(match plain(value("a method, such as nearest")?).as_str() {
                    "smooth" => Filter::Cubic,
                    "sharper" => Filter::Lanczos,
                    "linear" => Filter::Linear,
                    "nearest" => Filter::Nearest,
                    "shapes" => Filter::Shapes,
                    other => return Err(format!("unknown method “{other}”: use smooth, sharper, linear, nearest or shapes")),
                });
            }
            "--quality" => {
                let quality = plain(value("a number from 1 to 100")?).parse().ok().filter(|q| (1..=100).contains(q));
                self.quality = Some(quality.ok_or("--quality needs a number from 1 to 100")?);
            }
            "--out" => self.folder = Some(PathBuf::from(value("a folder")?)),
            "--ending" => {
                let ending = value("some text")?.to_string_lossy().into_owned();
                if ending.contains(['/', '\\']) {
                    return Err("--ending is a part of a name, with no folder in it".to_owned());
                }
                self.ending = ending;
            }
            "--replace" => self.replace = true,
            "--info" => self.info = true,
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// Do it. `known` are the steps kept in the settings. Returns how many
    /// files it could not be done to.
    pub fn run(&self, files: &[PathBuf], known: &[Routine]) -> Result<usize, String> {
        if files.is_empty() {
            return Err("no files were named".to_owned());
        }
        if self.method.is_some() && self.size.is_none() {
            return Err("--method goes with --size".to_owned());
        }
        let files = spread(files)?;
        let routine = self.routine(known)?;
        let output = Output {
            folder: self.folder.clone(),
            ending: self.ending.clone(),
            format: self.format,
            replace: self.replace,
            quality: self.quality,
        };
        let mut failed = 0;
        for file in &files {
            let name = file.display();
            let done = if self.info {
                io::load_noted(file, 0).map(|(doc, note)| (format!("{name}: {}", told(&doc)), note.into_iter().collect()))
            } else {
                output.run(&routine, file).map(|(path, notes)| (path.display().to_string(), notes))
            };
            match done {
                Ok((line, notes)) => {
                    // Nobody may be left to read it, as after `| head`.
                    if writeln!(std::io::stdout(), "{line}").is_err() && self.info {
                        break;
                    }
                    notes.iter().for_each(|note| eprintln!("specks: {name}: {note}"));
                }
                Err(e) => {
                    eprintln!("specks: {name}: {e}");
                    failed += 1;
                }
            }
        }
        Ok(failed)
    }

    /// All that is to be done to each, as one list of steps.
    fn routine(&self, known: &[Routine]) -> Result<Routine, String> {
        let mut all = Routine { name: "Steps".to_owned(), ..Default::default() };
        for which in &self.steps {
            let name = which.to_string_lossy();
            let path = Path::new(which);
            let kept =
                || known.iter().find(|r| r.name == name).or_else(|| known.iter().find(|r| r.name.to_lowercase() == name.to_lowercase()));
            let routine = if path.is_file() {
                let (routine, missing) = Routine::load(path).map_err(|e| format!("{name}: {e}"))?;
                if missing > 0 {
                    eprintln!("specks: {name}: {missing} of its steps are not known to this version and are left out");
                }
                routine
            } else {
                kept().cloned().ok_or_else(|| {
                    let names: Vec<String> = known.iter().map(|r| format!("“{}”", r.name)).collect();
                    let there = if names.is_empty() { "none are kept".to_owned() } else { format!("there are {}", names.join(", ")) };
                    format!("no file and no steps are called “{name}”: {there}")
                })?
            };
            all.steps.extend(routine.steps);
        }
        if let Some(to) = self.size {
            all.steps.push(Entry { on: true, step: Step::Scale { to, by: self.method.unwrap_or(Filter::Cubic) } });
        }
        Ok(all)
    }
}

/// The format that is called so, if it can be written.
fn format(name: &str) -> Result<&'static str, String> {
    let name = name.trim_start_matches('.');
    let all = || io::FLAT_EXTENSIONS.iter().chain([&io::LAYERED_EXTENSION, &io::PHOTOSHOP_EXTENSION, &io::DRAWING_EXTENSION]);
    all().find(|e| **e == name).copied().ok_or_else(|| {
        let all: Vec<&str> = all().copied().collect();
        format!("“{name}” is no format that can be written: use one of {}", all.join(", "))
    })
}

fn size(text: &str) -> Option<Size> {
    let whole = |t: &str| t.trim().parse::<i32>().ok().filter(|n| *n > 0);
    if let Some(part) = text.strip_suffix('%') {
        return part.trim().parse::<f32>().ok().filter(|p| p.is_finite() && *p > 0.0).map(Size::Percent);
    }
    match text.split_once(['x', '×']) {
        None => whole(text).map(Size::Longest),
        Some((w, "")) => whole(w).map(Size::Width),
        Some(("", h)) => whole(h).map(Size::Height),
        Some((w, h)) => Some(Size::Exactly(whole(w)?, whole(h)?)),
    }
}

/// The files themselves, and of folders what is in them that can be opened.
fn spread(files: &[PathBuf]) -> Result<Vec<PathBuf>, String> {
    let mut all = Vec::new();
    for file in files {
        if !file.is_dir() {
            all.push(file.clone());
            continue;
        }
        let inside = std::fs::read_dir(file).map_err(|e| format!("{}: {e}", file.display()))?;
        let mut inside: Vec<PathBuf> = inside.flatten().map(|e| e.path()).filter(|p| p.is_file() && io::is_supported(p)).collect();
        inside.sort();
        if inside.is_empty() {
            eprintln!("specks: {}: no images are in it", file.display());
        }
        all.extend(inside);
    }
    Ok(all)
}

/// What an image is, in a line.
fn told(doc: &Document) -> String {
    let count = |n: usize, what: &str| format!("{n} {what}{}", if n == 1 { "" } else { "s" });
    let state = &doc.state;
    let mut parts = vec![format!("{} × {} px", doc.width(), doc.height()), count(state.layers.len(), "layer")];
    if state.animated() {
        parts.push(count(state.frames.len(), "frame"));
    }
    parts.push(state.space.name().to_owned());
    parts.push(format!("{} bits", if state.deep { 16 } else { 8 }));
    if let Some(indexed) = &state.indexed {
        parts.push(format!("a palette of {}", indexed.variants[indexed.current].colors.len()));
    }
    if let Some(ppi) = state.ppi {
        parts.push(format!("{} ppi", (ppi * 100.0).round() / 100.0));
    }
    parts.join(", ")
}

/// A program without a console, as it is on Windows, has to take up that of
/// the program it was started from to say anything.
pub fn speak() {
    #[cfg(windows)]
    // SAFETY: it takes no pointers, and failing (there is none) does no harm.
    unsafe {
        use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
        AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::Rgba;

    fn asked(line: &str) -> Result<Batch, String> {
        let mut batch = Batch::default();
        let mut words = line.split(' ').map(OsString::from);
        while let Some(word) = words.next() {
            assert!(batch.take(&word.to_string_lossy(), || words.next())?, "{word:?}");
        }
        Ok(batch)
    }

    #[test]
    fn options_are_read_or_told_what_is_wrong() {
        let batch = asked("--to .JPG --size 800x --method nearest --quality 70 --ending -small --replace").unwrap();
        assert_eq!(
            (batch.format, batch.size, batch.method, batch.quality),
            (Some("jpg"), Some(Size::Width(800)), Some(Filter::Nearest), Some(70))
        );
        assert_eq!((batch.ending.as_str(), batch.replace), ("-small", true));
        let sizes =
            [("50%", Size::Percent(50.0)), ("x600", Size::Height(600)), ("1200", Size::Longest(1200)), ("8x6", Size::Exactly(8, 6))];
        assert!(sizes.iter().all(|(text, size)| super::size(text) == Some(*size)));
        for wrong in
            ["--to aseprite", "--to", "--size big", "--size 0", "--size -5%", "--size x", "--quality 101", "--method best", "--ending a/b"]
        {
            assert!(asked(wrong).is_err(), "{wrong}");
        }
        assert_eq!(Batch::default().take("--fast", || None), Ok(false));
        assert!(asked("--method nearest").unwrap().run(&["a.png".into()], &[]).is_err());
        assert!(asked("--to png").unwrap().run(&[], &[]).is_err());
    }

    #[test]
    fn a_folder_is_put_through_steps_and_scaled() {
        let folder = std::env::temp_dir().join(format!("specks-batch-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let doc = Document::new(0, "x", 40, 20, Some(Rgba::WHITE));
        for name in ["a.png", "b.ora"] {
            io::save(&doc, &folder.join(name)).unwrap();
        }
        std::fs::write(folder.join("notes.txt"), "no picture").unwrap();
        let invert = Entry { on: true, step: Step::Effect(crate::filters::Effect::Invert) };
        let flat = Entry { on: true, step: Step::Plain(crate::routine::Plain::Flatten) };
        let known = [Routine { name: "Turn Round".into(), steps: vec![flat, invert], key: None }];
        let mut batch = asked("--to png --size 50%").unwrap();
        (batch.steps, batch.folder) = (vec!["turn round".into()], Some(folder.join("out")));
        for _ in 0..2 {
            assert_eq!(batch.run(std::slice::from_ref(&folder), &known), Ok(0));
        }
        let there = |name: &str| folder.join("out").join(name).exists();
        assert!(["a.png", "b.png", "a-2.png", "b-2.png"].iter().all(|n| there(n)));
        let made = io::load(&folder.join("out/b.png"), 1).unwrap();
        assert_eq!((made.width(), made.height()), (20, 10));
        assert!(crate::composite::sample_merged(made.source(), 5, 5)[0] < 0.01);

        batch.replace = true;
        assert_eq!(batch.run(std::slice::from_ref(&folder), &known), Ok(0));
        assert!(!there("a-3.png"));
        // A file is not written over by what is made of it.
        batch.folder = None;
        assert_eq!(batch.run(&[folder.join("a.png"), folder.join("none.png")], &known), Ok(2));
        batch.steps = vec!["nothing".into()];
        assert!(batch.run(&[folder.join("a.png")], &known).unwrap_err().contains("“Turn Round”"));
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
