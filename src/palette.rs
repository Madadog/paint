//! Palettes: named rows of colours to pick from, and the files they are
//! swapped in — GIMP's `.gpl`, which most paint programs read, and plain
//! lists of hex colours.

use crate::color::Rgba;

/// More colours than this in one palette are not taken in.
pub const MAX_COLORS: usize = 1024;

#[derive(Clone, Debug, PartialEq)]
pub struct Palette {
    pub name: String,
    pub colors: Vec<Rgba>,
}

impl Palette {
    /// The palette Specks comes with: greys, three rings of hues, and some
    /// earths and skin tones.
    pub fn builtin() -> Palette {
        let mut colors: Vec<Rgba> = [0.0, 0.2, 0.4, 0.6, 0.8, 1.0].iter().map(|&v| Rgba::rgb(v, v, v)).collect();
        for (s, v) in [(0.85, 0.95), (0.6, 0.7), (0.35, 1.0)] {
            for i in 0..12 {
                colors.push(Rgba::from_hsv([i as f32 / 12.0, s, v]));
            }
        }
        for (r, g, b) in [(84, 52, 34), (133, 87, 53), (181, 128, 84), (222, 172, 128), (242, 208, 176), (252, 232, 214)] {
            colors.push(Rgba::from_u8(r, g, b));
        }
        Palette { name: "Specks".to_owned(), colors }
    }

    /// Read a palette from the text of a file: a GIMP palette, or any text
    /// with one hex colour to a line. `fallback` names it if the file does not.
    pub fn parse(text: &str, fallback: &str) -> Result<Palette, String> {
        let mut name = String::new();
        let mut colors = Vec::new();
        let first = |line: &str| line.trim().split(|c: char| c.is_whitespace() || c == ',' || c == ';').next().unwrap_or("").to_owned();
        // Eight digits say how much covers as well: Paint.NET has that first,
        // and others have it last.
        let eight = |w: &String| w.len() == 8 && w.bytes().all(|b| b.is_ascii_hexdigit());
        let covers_last = text.lines().map(first).filter(eight).any(|w| !w[..2].eq_ignore_ascii_case("ff"))
            && text.lines().map(first).filter(eight).all(|w| w[6..].eq_ignore_ascii_case("ff"));
        for line in text.lines() {
            let line = line.trim();
            if let Some(rest) = line.strip_prefix("Name:") {
                name = rest.trim().to_owned();
                continue;
            }
            // "255   0   0  Red": three numbers, then perhaps a name.
            let mut parts = line.split_whitespace();
            let numbers: Vec<u8> = parts.by_ref().take(3).map_while(|p| p.parse::<u8>().ok()).collect();
            let color = match numbers[..] {
                [r, g, b] => Some(Rgba::from_u8(r, g, b)),
                // "#ff0000", "ff0000", or either with something after it.
                _ => match first(line) {
                    w if eight(&w) => Rgba::parse_hex(if covers_last { &w[..6] } else { &w[2..] }),
                    w if w.len() == 9 && w.starts_with('#') && w.is_ascii() => Rgba::parse_hex(&w[..7]),
                    w if w.len() >= 6 => Rgba::parse_hex(&w),
                    _ => None,
                },
            };
            if let Some(c) = color
                && colors.len() < MAX_COLORS
            {
                colors.push(c);
            }
        }
        if colors.is_empty() {
            return Err("there are no colours in it".to_owned());
        }
        if name.is_empty() {
            name = fallback.to_owned();
        }
        Ok(Palette { name, colors })
    }

    /// The palette as a GIMP palette file.
    pub fn to_gpl(&self) -> String {
        let mut out = format!("GIMP Palette\nName: {}\nColumns: 0\n#\n", self.name.replace('\n', " "));
        for c in &self.colors {
            let [r, g, b] = c.to_rgb8();
            out.push_str(&format!("{r:3} {g:3} {b:3}\t{}\n", c.hex()));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palettes_go_to_gimp_files_and_back() {
        let p = Palette { name: "Warm".to_owned(), colors: vec![Rgba::from_u8(255, 128, 0), Rgba::from_u8(12, 34, 56), Rgba::BLACK] };
        let text = p.to_gpl();
        assert!(text.starts_with("GIMP Palette\nName: Warm\n"));
        let back = Palette::parse(&text, "file name").unwrap();
        assert_eq!(back.name, "Warm");
        assert_eq!(back.colors.iter().map(|c| c.to_rgb8()).collect::<Vec<_>>(), [[255, 128, 0], [12, 34, 56], [0, 0, 0]]);
        assert_eq!(Palette::parse(&Palette::builtin().to_gpl(), "x").unwrap().colors.len(), Palette::builtin().colors.len());
    }

    #[test]
    fn other_peoples_palette_files_are_read() {
        // As GIMP writes them, with a comment, a column count and colour names.
        let gimp = "GIMP Palette\nName: Tango\nColumns: 3\n# a comment\n252 233  79\tButter 1\n  0   0   0 Black\n300 0 0 not a colour\n";
        let p = Palette::parse(gimp, "tango").unwrap();
        assert_eq!((p.name.as_str(), p.colors.len()), ("Tango", 2));
        assert_eq!(p.colors[0].to_rgb8(), [252, 233, 79]);
        // A plain list of hex colours, as Lospec hands them out.
        let hex = "1a1c2c\n#5d275d\n\nb13e53 ; a red\n";
        let p = Palette::parse(hex, "sweetie").unwrap();
        assert_eq!((p.name.as_str(), p.colors.len()), ("sweetie", 3));
        assert_eq!(p.colors[2].to_rgb8(), [0xb1, 0x3e, 0x53]);
        // Paint.NET has how much covers before each, and others have it behind.
        let p = Palette::parse("; Paint.NET Palette File\n; 1a1c2cff\nFF102030\n80405060\n", "x").unwrap();
        assert_eq!(p.colors.iter().map(|c| c.to_rgb8()).collect::<Vec<_>>(), [[0x10, 0x20, 0x30], [0x40, 0x50, 0x60]]);
        let p = Palette::parse("102030ff\n405060FF\n#70809010\n", "x").unwrap();
        assert_eq!(p.colors.iter().map(|c| c.to_rgb8()).collect::<Vec<_>>(), [[0x10, 0x20, 0x30], [0x40, 0x50, 0x60], [0x70, 0x80, 0x90]]);
        assert!(Palette::parse("nothing here\nat all", "x").is_err());
        assert!(Palette::parse("", "x").is_err());
    }
}
