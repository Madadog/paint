//! Video: VP8 in WebM files, which browsers and players show and anybody may
//! write. Made for pictures that are painted on, where most of a frame is as
//! it was in the one before; it does not look for things that move.

mod tables;
pub mod vp8;
pub mod webm;

/// How many pixels a film may have across or down.
pub const LARGEST: i32 = 4096;

/// The pictures of a film one after another, packed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Film {
    pub w: i32,
    pub h: i32,
    pub frames: Vec<Packed>,
}

/// One of them: all of the picture, or what is different from the one before.
#[derive(Clone, Debug, PartialEq)]
pub struct Packed {
    pub whole: bool,
    pub bytes: std::sync::Arc<[u8]>,
}

impl Film {
    /// How much room it takes.
    pub fn bytes(&self) -> usize {
        self.frames.iter().map(|f| f.bytes.len()).sum()
    }
}
