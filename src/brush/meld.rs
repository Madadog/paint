//! Ways for paper, or a second brush, to take away from what a brush lays
//! down.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum Meld {
    #[default]
    Multiply,
    Darken,
    Subtract,
    Overlay,
    Dodge,
    Burn,
    LinearDodge,
    LinearBurn,
    HardMix,
    SoftMix,
}

impl Meld {
    pub const ALL: [Meld; 10] = [
        Meld::Multiply,
        Meld::Darken,
        Meld::Subtract,
        Meld::Overlay,
        Meld::Dodge,
        Meld::Burn,
        Meld::LinearDodge,
        Meld::LinearBurn,
        Meld::HardMix,
        Meld::SoftMix,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Meld::Multiply => "Multiply",
            Meld::Darken => "Darken",
            Meld::Subtract => "Subtract",
            Meld::Overlay => "Overlay",
            Meld::Dodge => "Colour Dodge",
            Meld::Burn => "Colour Burn",
            Meld::LinearDodge => "Linear Dodge",
            Meld::LinearBurn => "Linear Burn",
            Meld::HardMix => "Hard Mix",
            Meld::SoftMix => "Soft Mix",
        }
    }

    /// How much paint is left of `paint` where the other has `other`. Where
    /// there was none there is none.
    #[inline]
    pub fn apply(self, paint: f32, other: f32) -> f32 {
        if paint <= 0.0 {
            return 0.0;
        }
        let (d, s) = (paint, other);
        let v = match self {
            Meld::Multiply => d * s,
            Meld::Darken => d.min(s),
            Meld::Subtract => d - s,
            Meld::Overlay => {
                if d <= 0.5 {
                    2.0 * d * s
                } else {
                    1.0 - 2.0 * (1.0 - d) * (1.0 - s)
                }
            }
            Meld::Dodge => d / (1.0 - s).max(1e-4),
            Meld::Burn => 1.0 - (1.0 - d) / s.max(1e-4),
            Meld::LinearDodge => d + s,
            Meld::LinearBurn => d + s - 1.0,
            Meld::HardMix => f32::from(d + s > 1.0),
            Meld::SoftMix => 3.0 * d - 2.0 * (1.0 - s),
        };
        v.clamp(0.0, 1.0)
    }
}
