//! Selections kept in the image by name, to be taken up again later.

use crate::document::Document;
use crate::selection::{SelectOp, Selection};
use std::sync::Arc;

/// As many as a Photoshop file has room for beside the colours.
pub const MOST: usize = 50;

#[derive(Clone)]
pub struct Kept {
    pub name: String,
    pub area: Arc<Selection>,
}

impl Document {
    /// A name for the next one.
    pub fn kept_name(&self) -> String {
        (1..).map(|n| format!("Selection {n}")).find(|name| self.state.kept.iter().all(|k| k.name != *name)).unwrap()
    }

    /// Keep what is selected, in place of what was kept under that name.
    /// False if nothing is selected, or there is no more room.
    pub fn keep_selection(&mut self, name: &str) -> bool {
        let Some(area) = self.state.selection.clone() else { return false };
        let at = self.state.kept.iter().position(|k| k.name == name);
        if at.is_none() && self.state.kept.len() >= MOST {
            return false;
        }
        self.checkpoint("Keep selection");
        let kept = Kept { name: name.to_owned(), area };
        match at {
            Some(at) => self.state.kept[at] = kept,
            None => self.state.kept.push(kept),
        }
        true
    }

    /// Select what was kept, or join it with what is selected.
    pub fn select_kept(&mut self, at: usize, op: SelectOp) -> bool {
        let Some(kept) = self.state.kept.get(at).cloned() else { return false };
        let new = match (&self.state.selection, op) {
            (_, SelectOp::Replace) | (None, SelectOp::Add) => kept.area,
            (Some(old), op) => Arc::new(old.combined(&kept.area, op)),
            (None, _) => return false,
        };
        self.checkpoint_selection("Kept selection");
        self.state.selection = Some(new).filter(|s| !s.is_empty());
        true
    }

    pub fn drop_kept(&mut self, at: usize) {
        if at < self.state.kept.len() {
            self.checkpoint("Drop kept selection");
            self.state.kept.remove(at);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tiles::IRect;

    #[test]
    fn kept_selections_come_back_and_go_along() {
        let mut d = Document::new(1, "t", 40, 30, None);
        let rect = |x0, x1| Selection::from_rect(40, 30, IRect::new(x0, 5, x1, 15));
        assert!(!d.keep_selection("None"));
        d.set_selection(Some(rect(5, 10)), "Select");
        assert!(d.keep_selection("Left") && d.kept_name() == "Selection 1");
        d.set_selection(Some(rect(20, 30)), "Select");
        assert!(d.select_kept(0, SelectOp::Add));
        let at = |d: &Document, x| d.selection().map_or(0, |s| s.get(x, 10));
        assert_eq!([at(&d, 7), at(&d, 25), at(&d, 15)], [255, 255, 0]);
        // What is done to the whole image is done to them.
        d.flip_horizontal();
        d.deselect();
        assert!(d.select_kept(0, SelectOp::Replace));
        assert_eq!([at(&d, 32), at(&d, 7)], [255, 0]);
        // Under the same name it takes its place.
        d.select_all();
        assert!(d.keep_selection("Left") && d.state.kept.len() == 1);
        d.undo();
        assert_eq!(d.state.kept[0].area.get(0, 0), 0);
        d.drop_kept(0);
        assert!(d.state.kept.is_empty());
    }
}
