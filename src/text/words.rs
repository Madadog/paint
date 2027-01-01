//! What a text says, and which parts of it look different from the rest.

use serde::{Deserialize, Serialize};
use std::ops::Range;
use unicode_segmentation::{GraphemeCursor, UnicodeSegmentation};

/// How letters look.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Look {
    /// The font's family, and which of its fonts.
    pub family: String,
    pub face: String,
    /// What of a font that slides is set otherwise than its face has it: the
    /// four letters that stand for it in the font, and how far.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub axes: Vec<(String, f32)>,
    /// The height of the font's em square, in pixels.
    pub size: f32,
    /// Extra room after every letter, in pixels.
    pub spacing: f32,
    pub underline: bool,
    pub strike: bool,
    /// Their own colour, if it is not the whole text's.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<[f32; 4]>,
}

impl Default for Look {
    fn default() -> Self {
        super::TextOptions::default().look()
    }
}

/// Part of a text, in bytes, with a look of its own.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Stretch {
    pub from: usize,
    pub to: usize,
    pub look: Look,
}

/// A text with its looks. What no stretch covers looks as the text as a
/// whole does.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Words {
    pub text: String,
    /// In order, none over another.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub looks: Vec<Stretch>,
}

impl From<&str> for Words {
    fn from(text: &str) -> Self {
        Words { text: text.to_owned(), looks: Vec::new() }
    }
}

impl Words {
    /// The whole text in stretches of one look, where `base` is that of
    /// what has none of its own. Stretches that make no sense, as a file
    /// may have them, are left out.
    pub fn stretches(&self, base: &Look) -> Vec<Stretch> {
        let mut out: Vec<Stretch> = Vec::new();
        let mut push = |from: usize, to: usize, look: &Look| {
            if from >= to {
                return;
            }
            match out.last_mut().filter(|last| last.look == *look) {
                Some(last) => last.to = to,
                None => out.push(Stretch { from, to, look: look.clone() }),
            }
        };
        let mut at = 0;
        for s in &self.looks {
            let sound = s.from >= at && s.to <= self.text.len() && self.text.is_char_boundary(s.from) && self.text.is_char_boundary(s.to);
            if sound && s.from < s.to {
                push(at, s.from, base);
                push(s.from, s.to, &s.look);
                at = s.to;
            }
        }
        push(at, self.text.len(), base);
        out
    }

    /// The look of the letter before a place, which is what is typed there
    /// gets; at the very start, of the letter after it.
    pub fn look_at(&self, at: usize, base: &Look) -> Look {
        let own = |i: usize| self.looks.iter().find(|s| (s.from..s.to).contains(&i)).map_or(base, |s| &s.look);
        own(at.saturating_sub(1)).clone()
    }

    /// Change the looks of part of the text.
    pub fn restyle(&mut self, range: Range<usize>, base: &Look, change: impl Fn(&mut Look)) {
        let mut out = Vec::new();
        for s in self.stretches(base) {
            let (a, b) = (range.start.clamp(s.from, s.to), range.end.clamp(s.from, s.to));
            out.push(Stretch { from: s.from, to: a, look: s.look.clone() });
            let mut look = s.look.clone();
            change(&mut look);
            out.push(Stretch { from: a, to: b.max(a), look });
            out.push(Stretch { from: b.max(a), to: s.to, look: s.look });
        }
        self.looks = out;
        self.tidy(base);
    }

    /// Put words in at a place. Where those have no look of their own they
    /// get that of what is before them.
    pub fn insert(&mut self, at: usize, words: &Words, base: &Look) {
        let n = words.text.len();
        let here = self.look_at(at, base);
        let mut out = Vec::new();
        for s in self.stretches(base) {
            if s.to <= at {
                out.push(s);
            } else if s.from >= at {
                out.push(Stretch { from: s.from + n, to: s.to + n, look: s.look });
            } else {
                out.push(Stretch { from: s.from, to: at, look: s.look.clone() });
                out.push(Stretch { from: at + n, to: s.to + n, look: s.look });
            }
        }
        out.extend(words.stretches(&here).into_iter().map(|s| Stretch { from: s.from + at, to: s.to + at, look: s.look }));
        out.sort_by_key(|s| s.from);
        self.text.insert_str(at, &words.text);
        self.looks = out;
        self.tidy(base);
    }

    /// Take part of the text out.
    pub fn remove(&mut self, range: Range<usize>, base: &Look) {
        let n = range.end - range.start;
        let moved = |i: usize| if i <= range.start { i } else { i.max(range.end) - n };
        for s in &mut self.looks {
            (s.from, s.to) = (moved(s.from), moved(s.to));
        }
        self.text.replace_range(range, "");
        self.tidy(base);
    }

    /// Part of the text, with its looks.
    pub fn part(&self, range: Range<usize>, base: &Look) -> Words {
        let looks = self.stretches(base).into_iter().filter_map(|s| {
            let (from, to) = (s.from.max(range.start), s.to.min(range.end));
            (from < to).then(|| Stretch { from: from - range.start, to: to - range.start, look: s.look })
        });
        Words { looks: looks.collect(), text: self.text[range.clone()].to_owned() }
    }

    /// Keep only the stretches that differ from the whole.
    pub fn tidy(&mut self, base: &Look) {
        self.looks = self.stretches(base);
        self.looks.retain(|s| s.look != *base);
    }

    /// The place one letter on, and one back: what a reader takes for a
    /// letter, whatever it is made of.
    pub fn next(&self, at: usize) -> usize {
        GraphemeCursor::new(at, self.text.len(), true).next_boundary(&self.text, 0).ok().flatten().unwrap_or(self.text.len())
    }

    pub fn before(&self, at: usize) -> usize {
        GraphemeCursor::new(at, self.text.len(), true).prev_boundary(&self.text, 0).ok().flatten().unwrap_or(0)
    }

    /// The end of the word at or after a place, and the start of the one
    /// at or before it.
    pub fn next_word(&self, at: usize) -> usize {
        let word = self.text[at..].unicode_word_indices().next();
        word.map_or(self.text.len(), |(i, w)| at + i + w.len())
    }

    pub fn word_before(&self, at: usize) -> usize {
        self.text[..at].unicode_word_indices().next_back().map_or(0, |(i, _)| i)
    }

    /// The word, or the run of blanks or signs, at a place.
    pub fn word_at(&self, at: usize) -> Range<usize> {
        let mut words = self.text.split_word_bound_indices().map(|(i, w)| i..i + w.len());
        words.find(|w| w.contains(&at) || w.end == self.text.len()).unwrap_or(at..at)
    }

    /// The line of text, from one line break to the next, at a place.
    pub fn paragraph_at(&self, at: usize) -> Range<usize> {
        let from = self.text[..at].rfind('\n').map_or(0, |i| i + 1);
        from..self.text[at..].find('\n').map_or(self.text.len(), |i| at + i)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sized(size: f32) -> Look {
        Look { size, ..Look::default() }
    }

    fn told(w: &Words, base: &Look) -> Vec<(String, f32)> {
        w.stretches(base).iter().map(|s| (w.text[s.from..s.to].to_owned(), s.look.size)).collect()
    }

    #[test]
    fn looks_stay_with_their_letters() {
        let base = sized(10.0);
        let mut w = Words::from("one two three");
        w.restyle(4..7, &base, |l| l.size = 20.0);
        assert_eq!(told(&w, &base), [("one ".into(), 10.0), ("two".into(), 20.0), (" three".into(), 10.0)]);
        // What is typed looks like what is before it.
        w.insert(7, &"x".into(), &base);
        w.insert(4, &"y".into(), &base);
        assert_eq!(told(&w, &base), [("one y".into(), 10.0), ("twox".into(), 20.0), (" three".into(), 10.0)]);
        w.remove(3..6, &base);
        assert_eq!(told(&w, &base), [("one".into(), 10.0), ("wox".into(), 20.0), (" three".into(), 10.0)]);
        // Cut out and put in elsewhere, they keep their look.
        let cut = w.part(2..4, &base);
        assert_eq!(told(&cut, &base), [("e".into(), 10.0), ("w".into(), 20.0)]);
        w.insert(0, &cut, &base);
        assert_eq!(told(&w, &base)[..3], [("e".into(), 10.0), ("w".into(), 20.0), ("one".into(), 10.0)]);
        // All alike again, there is nothing to keep.
        let all = 0..w.text.len();
        w.restyle(all, &base, |l| l.size = 10.0);
        assert!(w.looks.is_empty());
        // What a file has that makes no sense is passed over.
        let odd = Words {
            text: "é€".to_owned(),
            looks: [(1, 2), (0, 2), (1, 5), (2, 90), (2, 5)].map(|(from, to)| Stretch { from, to, look: sized(30.0) }).to_vec(),
        };
        assert_eq!(told(&odd, &base), [("é€".into(), 30.0)]);
        assert!(Words::default().stretches(&base).is_empty());
    }

    #[test]
    fn letters_and_words_are_what_a_reader_takes_for_them() {
        let w = Words::from("a\u{301}b go-on 👩‍🎨!");
        assert_eq!((w.next(0), w.before(3), w.before(0)), (3, 0, 0));
        let painter = w.text.find('👩').unwrap();
        assert_eq!(w.next(painter), w.text.len() - 1);
        assert_eq!((w.next_word(0), w.next_word(4), w.word_before(7)), (4, 7, 5));
        assert_eq!((w.word_at(1), w.word_at(4)), (0..4, 4..5));
        assert_eq!(w.word_at(w.text.len()), w.text.len() - 1..w.text.len());
        let lines = Words::from("one\n\ntwo");
        assert_eq!((lines.paragraph_at(1), lines.paragraph_at(4), lines.paragraph_at(8)), (0..3, 4..4, 5..8));
    }
}
