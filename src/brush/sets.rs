//! The brushes one can choose from, in sets: those that are built in, one's
//! own, and those that were read from files of this and other programs.
//! Each of the latter two is a file of its own beside the settings.

use super::own::{OwnTip, Paper};
use super::{Brush, Tip, presets};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// What files of sets are called, which are compressed JSON.
pub const EXTENSION: &str = "speckbrushes";
/// The set that brushes one has made go to.
pub const MINE: &str = "My brushes";
/// Files of brushes that can be read.
pub const READABLE: &[&str] = &[EXTENSION, "bundle", "kpp", "abr", "brush", "brushset", "gbr", "gih"];
/// A set file is not read beyond this, unpacked.
const LARGEST_FILE: u64 = 1 << 30;

/// Brushes that belong together, and what could not be brought over.
#[derive(Default)]
pub struct Found {
    pub name: String,
    pub brushes: Vec<Brush>,
    pub notes: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    BuiltIn,
    Mine,
    Added,
}

pub struct BrushSet {
    pub name: String,
    pub kind: Kind,
    pub brushes: Vec<Brush>,
    /// Where it is kept.
    file: Option<PathBuf>,
}

/// All the sets there are.
pub struct Library {
    pub sets: Vec<BrushSet>,
    /// Where they are kept, if anywhere.
    folder: Option<PathBuf>,
}

/// Whether a file, by its name, is one of brushes.
pub fn holds_brushes(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| READABLE.contains(&&*e.to_ascii_lowercase()))
}

/// Read a file of brushes, whoever's they are.
pub fn read(path: &Path) -> Result<Vec<Found>, String> {
    let extension = path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
    let stem = path.file_stem().and_then(|n| n.to_str()).unwrap_or("Brushes").replace('_', " ");
    match &*extension {
        "bundle" | "kpp" => Ok(vec![crate::krita::read(path)?]),
        _ => {
            let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
            match &*extension {
                "abr" => crate::abr::read(&bytes, &stem),
                "brush" | "brushset" => Ok(vec![crate::procreate::read(&bytes, &stem)?]),
                "gbr" | "gih" => {
                    let (tip, size, spacing) = crate::gimp::read_tip(&bytes, &stem)?;
                    let mut brush = Brush {
                        name: tip.name.clone(),
                        tip: Tip::Own,
                        own_tip: Some(Arc::new(tip)),
                        size,
                        spacing: spacing.clamp(0.01, 10.0),
                        ..Brush::default()
                    };
                    brush.clamp_size();
                    Ok(vec![Found { name: "GIMP".to_owned(), brushes: vec![brush], notes: Vec::new() }])
                }
                _ => {
                    let (name, brushes) = unpack(&bytes)?;
                    Ok(vec![Found { name, brushes, notes: Vec::new() }])
                }
            }
        }
    }
}

// --------------------------------------------------------------- files

/// A brush, and which of the file's tips and papers it has: many brushes
/// of a set may share one.
#[derive(Serialize, Deserialize)]
struct Kept {
    brush: Brush,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tip: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    paper: Option<usize>,
    /// The same of its second brush.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    second_tip: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    second_paper: Option<usize>,
}

#[derive(Serialize, Deserialize)]
struct File {
    /// What kind of file it is, and the oldest version that can read it.
    speck_brushes: u32,
    name: String,
    tips: Vec<Arc<OwnTip>>,
    papers: Vec<Arc<Paper>>,
    brushes: Vec<Kept>,
}

/// Its place in `all`, where it is put if it is not there.
fn place<T: PartialEq>(all: &mut Vec<Arc<T>>, one: Option<Arc<T>>) -> Option<usize> {
    let one = one?;
    let found = all.iter().position(|o| Arc::ptr_eq(o, &one)).or_else(|| all.iter().position(|o| *o == one));
    Some(found.unwrap_or_else(|| {
        all.push(one);
        all.len() - 1
    }))
}

fn pack(name: &str, brushes: &[Brush]) -> Result<Vec<u8>, String> {
    let (mut tips, mut papers) = (Vec::new(), Vec::new());
    let brushes = brushes
        .iter()
        .map(|b| {
            let mut brush = b.clone();
            let (tip, paper) = (place(&mut tips, brush.own_tip.take()), place(&mut papers, brush.paper.take()));
            let second = brush.second.as_mut().map(|s| &mut s.brush);
            let (second_tip, second_paper) = match second {
                Some(s) => (place(&mut tips, s.own_tip.take()), place(&mut papers, s.paper.take())),
                None => (None, None),
            };
            Kept { brush, tip, paper, second_tip, second_paper }
        })
        .collect();
    let file = File { speck_brushes: 1, name: name.to_owned(), tips, papers, brushes };
    // Most of it is packed pictures: there is little to gain by trying hard.
    let mut out = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    serde_json::to_writer(&mut out, &file).map_err(|e| e.to_string())?;
    out.finish().map_err(|e| e.to_string())
}

fn unpack(bytes: &[u8]) -> Result<(String, Vec<Brush>), String> {
    let mut text = Vec::new();
    let read = flate2::read::GzDecoder::new(bytes).take(LARGEST_FILE).read_to_end(&mut text);
    read.map_err(|_| "it is not a set of brushes, or damaged".to_owned())?;
    let file: File = serde_json::from_slice(&text).map_err(|e| format!("it is not a set of brushes, or damaged ({e})"))?;
    if file.speck_brushes > 1 {
        return Err("it was made by a later version of Specks".to_owned());
    }
    let brushes = file.brushes.into_iter().map(|kept| {
        let tip = |i: Option<usize>| i.and_then(|i| file.tips.get(i)).cloned();
        let paper = |i: Option<usize>| i.and_then(|i| file.papers.get(i)).cloned();
        let mut b = kept.brush;
        (b.own_tip, b.paper) = (tip(kept.tip), paper(kept.paper));
        if let Some(s) = &mut b.second {
            (s.brush.own_tip, s.brush.paper) = (tip(kept.second_tip), paper(kept.second_paper));
        }
        b.clamp_size();
        b
    });
    Ok((file.name, brushes.collect()))
}

// ------------------------------------------------------------- library

impl Library {
    /// The built-in sets, and an empty one for one's own.
    pub fn new() -> Library {
        let mut sets: Vec<BrushSet> = Vec::new();
        for p in presets::catalog() {
            match sets.last_mut().filter(|s| s.name == p.category) {
                Some(set) => set.brushes.push(p.brush),
                None => sets.push(BrushSet { name: p.category.to_owned(), kind: Kind::BuiltIn, brushes: vec![p.brush], file: None }),
            }
        }
        sets.push(BrushSet { name: MINE.to_owned(), kind: Kind::Mine, brushes: Vec::new(), file: None });
        Library { sets, folder: None }
    }

    /// Take up the sets in a folder, and keep them there from now on.
    pub fn load(&mut self, folder: PathBuf) {
        let begun = std::time::Instant::now();
        let mut files: Vec<PathBuf> = std::fs::read_dir(&folder)
            .map(|dir| dir.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == EXTENSION)).collect())
            .unwrap_or_default();
        files.sort();
        // Each has to be unpacked, which several cores can share.
        let read = |path: PathBuf| (std::fs::read(&path).map_err(|e| e.to_string()).and_then(|b| unpack(&b)), path);
        let read: Vec<_> = files.into_par_iter().map(read).collect();
        for (set, path) in read {
            match set {
                Ok((name, brushes)) if name == MINE => {
                    let mine = self.mine();
                    (self.sets[mine].brushes, self.sets[mine].file) = (brushes, Some(path));
                }
                Ok((name, brushes)) => {
                    let name = self.free_name(&name);
                    self.sets.push(BrushSet { name, kind: Kind::Added, brushes, file: Some(path) });
                }
                Err(e) => log::warn!("cannot read the brushes in {}: {e}", path.display()),
            }
        }
        let added = self.mine() + 1;
        self.sets[added..].sort_by_key(|s| s.name.to_lowercase());
        self.folder = Some(folder);
        log::debug!("read the sets of brushes in {:?}", begun.elapsed());
    }

    /// Where one's own set is.
    pub fn mine(&self) -> usize {
        self.sets.iter().position(|s| s.kind == Kind::Mine).unwrap_or(0)
    }

    /// A name no other set has.
    fn free_name(&self, wanted: &str) -> String {
        let base = if wanted.trim().is_empty() { "Brushes" } else { wanted.trim() };
        let taken = |name: &str| self.sets.iter().any(|s| s.name == name);
        (1..).map(|n| if n == 1 { base.to_owned() } else { format!("{base} {n}") }).find(|name| !taken(name)).unwrap()
    }

    /// The brush of this name, from `set` if it has one.
    pub fn find(&self, set: &str, name: &str) -> Option<&Brush> {
        let first = self.sets.iter().filter(|s| s.name == set);
        first.chain(&self.sets).flat_map(|s| &s.brushes).find(|b| b.name == name)
    }

    /// Write a set to its file.
    fn keep(&mut self, i: usize) -> Result<(), String> {
        let Some(folder) = &self.folder else { return Ok(()) };
        let path = self.sets[i].file.clone().unwrap_or_else(|| {
            let plain: String = self.sets[i].name.chars().map(|c| if c.is_alphanumeric() { c } else { '-' }).take(60).collect();
            let names = (1..).map(|n| if n == 1 { format!("{plain}.{EXTENSION}") } else { format!("{plain}-{n}.{EXTENSION}") });
            names.map(|name| folder.join(name)).find(|p| !p.exists()).unwrap()
        });
        std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
        crate::files::replace_with(&path, &pack(&self.sets[i].name, &self.sets[i].brushes)?)?;
        self.sets[i].file = Some(path);
        Ok(())
    }

    /// Add a set. Brushes of the same name in it get numbers. The index of
    /// the set, and whether it could be kept.
    pub fn add(&mut self, name: &str, brushes: Vec<Brush>) -> (usize, Result<(), String>) {
        let name = self.free_name(name);
        self.sets.push(BrushSet { name, kind: Kind::Added, brushes: Vec::new(), file: None });
        let i = self.sets.len() - 1;
        for b in brushes {
            self.put(i, b);
        }
        (i, self.keep(i))
    }

    fn put(&mut self, set: usize, mut brush: Brush) -> String {
        let set = &mut self.sets[set].brushes;
        let name = if brush.name.trim().is_empty() { "Brush".to_owned() } else { brush.name.trim().to_owned() };
        brush.name = (1..)
            .map(|n| if n == 1 { name.clone() } else { format!("{name} {n}") })
            .find(|name| set.iter().all(|b| b.name != *name))
            .unwrap();
        set.push(brush);
        set[set.len() - 1].name.clone()
    }

    /// Put brushes among one's own. The name the last of them got.
    pub fn add_mine(&mut self, brushes: impl IntoIterator<Item = Brush>) -> (String, Result<(), String>) {
        let mine = self.mine();
        let last = brushes.into_iter().map(|b| self.put(mine, b)).last();
        (last.unwrap_or_default(), self.keep(mine))
    }

    /// Save over the brush of this name in one's own set, if it is there.
    pub fn update_mine(&mut self, brush: &Brush) -> Option<Result<(), String>> {
        let mine = self.mine();
        let at = self.sets[mine].brushes.iter().position(|b| b.name == brush.name)?;
        self.sets[mine].brushes[at] = brush.clone();
        Some(self.keep(mine))
    }

    pub fn remove_brush(&mut self, set: usize, brush: usize) -> Result<(), String> {
        self.sets[set].brushes.remove(brush);
        if self.sets[set].brushes.is_empty() && self.sets[set].kind == Kind::Added {
            return self.remove(set);
        }
        self.keep(set)
    }

    /// Remove a set that was added, and its file.
    pub fn remove(&mut self, i: usize) -> Result<(), String> {
        if self.sets[i].kind != Kind::Added {
            return Ok(());
        }
        if let Some(path) = &self.sets[i].file
            && let Err(e) = std::fs::remove_file(path)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            return Err(e.to_string());
        }
        self.sets.remove(i);
        Ok(())
    }

    pub fn rename(&mut self, i: usize, name: &str) -> Result<(), String> {
        if self.sets[i].kind != Kind::Added || name.trim().is_empty() || name.trim() == self.sets[i].name {
            return Ok(());
        }
        self.sets[i].name = String::new();
        self.sets[i].name = self.free_name(name);
        self.keep(i)
    }

    /// Write a set to a file for others.
    pub fn export(&self, i: usize, path: &Path) -> Result<(), String> {
        let set = self.sets.get(i).ok_or("the set is gone")?;
        crate::files::replace_with(path, &pack(&set.name, &set.brushes)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brush::own::{Cover, Picture};
    use crate::brush::{Meld, Second};

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("specks-sets-{}-{name}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        dir
    }

    fn stamp(name: &str, v: u8) -> Brush {
        let picture = Picture { w: 3, h: 2, px: vec![[v, v, v, 255]; 6] };
        let tip = OwnTip::from_frames(name, &[picture], Cover::Dark, Vec::new()).unwrap();
        Brush { name: name.to_owned(), tip: Tip::Own, own_tip: Some(Arc::new(tip)), ..Brush::default() }
    }

    #[test]
    fn sets_come_back_from_their_files() {
        let dir = folder("back");
        let mut lib = Library::new();
        lib.load(dir.clone());
        let a = stamp("A", 10);
        let twin = Brush { name: "A".to_owned(), size: 50.0, ..a.clone() };
        let both = Brush {
            name: "C".to_owned(),
            second: Some(Box::new(Second { brush: a.clone(), meld: Meld::Darken, scale: 0.5 })),
            ..stamp("x", 90)
        };
        let (i, kept) = lib.add("Inks", vec![a.clone(), twin, both.clone()]);
        kept.unwrap();
        assert_eq!(lib.sets[i].brushes.iter().map(|b| &*b.name).collect::<Vec<_>>(), ["A", "A 2", "C"]);
        // The second time it gets another name.
        let (j, kept) = lib.add("Inks", vec![a.clone()]);
        kept.unwrap();
        assert_eq!(lib.sets[j].name, "Inks 2");
        lib.rename(j, "Inks").unwrap();
        assert_eq!(lib.sets[j].name, "Inks 2");
        lib.rename(j, "Äther").unwrap();
        assert_eq!(lib.add_mine([stamp("Hand", 5), stamp("Hand", 6)]).0, "Hand 2");

        let mut again = Library::new();
        again.load(dir.clone());
        let names: Vec<_> = again.sets.iter().filter(|s| s.kind != Kind::BuiltIn).map(|s| (&*s.name, s.brushes.len())).collect();
        assert_eq!(names, [(MINE, 2), ("Inks", 3), ("Äther", 1)]);
        assert!(again.find("Inks", "C").unwrap() == &both);
        // Brushes that share a tip share it still.
        let inks = &again.sets.iter().find(|s| s.name == "Inks").unwrap().brushes;
        assert!(Arc::ptr_eq(inks[0].own_tip.as_ref().unwrap(), inks[1].own_tip.as_ref().unwrap()));

        let inks = again.sets.iter().position(|s| s.name == "Inks").unwrap();
        again.export(inks, &dir.join("out.speckbrushes")).unwrap();
        assert_eq!(read(&dir.join("out.speckbrushes")).unwrap()[0].brushes.len(), 3);
        again.remove(inks).unwrap();
        assert!(!dir.join("Inks.speckbrushes").exists() && again.find("", "C").is_none());
        // The last brush of a set takes the set with it.
        let last = again.sets.iter().position(|s| s.name == "Äther").unwrap();
        again.remove_brush(last, 0).unwrap();
        assert!(again.sets.iter().all(|s| s.name != "Äther"));
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn what_is_no_set_is_refused() {
        assert!(unpack(b"{}").is_err());
        let good = pack("x", &[stamp("A", 1)]).unwrap();
        assert!(unpack(&good[..good.len() / 2]).is_err());
        assert_eq!(unpack(&good).unwrap().1.len(), 1);
    }

    #[test]
    fn files_of_other_programs_are_told_by_their_names() {
        assert!(holds_brushes(Path::new("a/b.ABR")) && holds_brushes(Path::new("x.bundle")) && !holds_brushes(Path::new("x.png")));
        let dir = folder("gimp");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("dot.gbr"), crate::gimp::tests::gbr(9, 5, 200)).unwrap();
        let found = read(&dir.join("dot.gbr")).unwrap();
        assert_eq!((found[0].brushes[0].size, found[0].brushes[0].tip), (9.0, Tip::Own));
        std::fs::remove_dir_all(dir).ok();
    }
}
