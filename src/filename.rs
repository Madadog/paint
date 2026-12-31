//! What an image that has never been saved is called.
//!
//! The name is made from a pattern the user can change: letters that stand
//! for parts of the date and time, `#` for a number, and anything else as
//! it is written. `YYYY-MM-DD-Untitled` makes `2027-03-09-Untitled`.

/// The pattern unless the user writes another.
pub const DEFAULT: &str = "YYYY-MM-DD-Untitled";

/// The parts of the date and time a pattern can ask for, with what each is.
/// Longer ones come before those they begin with.
pub const PARTS: [(&str, &str); 7] = [
    ("YYYY", "the year"),
    ("YY", "the year, last two digits"),
    ("MM", "the month"),
    ("DD", "the day"),
    ("HH", "the hour, 00 to 23"),
    ("mm", "the minute"),
    ("ss", "the second"),
];

/// A moment as the clock on the wall shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Moment {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
}

impl Moment {
    /// Now, where the computer is.
    pub fn now() -> Self {
        let now = jiff::ZonedDateTime::now();
        Self {
            year: now.year().into(),
            month: now.month() as u32,
            day: now.day() as u32,
            hour: now.hour() as u32,
            minute: now.minute() as u32,
            second: now.second() as u32,
        }
    }

    fn part(&self, part: &str) -> String {
        match part {
            "YYYY" => format!("{:04}", self.year),
            "YY" => format!("{:02}", self.year.rem_euclid(100)),
            "MM" => format!("{:02}", self.month),
            "DD" => format!("{:02}", self.day),
            "HH" => format!("{:02}", self.hour),
            "mm" => format!("{:02}", self.minute),
            _ => format!("{:02}", self.second),
        }
    }

    /// A run of letters with the date in it, or `None` if it is a word.
    /// Only a run made wholly of parts counts, so that "YYYYMMDD" is a date
    /// and the "mm" of "hammer" is not.
    fn spell(&self, letters: &str) -> Option<String> {
        let (mut rest, mut out) = (letters, String::new());
        while !rest.is_empty() {
            let (part, _) = PARTS.iter().find(|(part, _)| rest.starts_with(part))?;
            out += &self.part(part);
            rest = &rest[part.len()..];
        }
        Some(out)
    }
}

/// The name a pattern makes at a moment, with a number in it. `#` is that
/// number, and `###` the number with at least three digits. A pattern
/// without one gets the number at its end, from the second image on.
fn fill_in(pattern: &str, at: Moment, number: u32) -> String {
    let mut out = String::new();
    let mut numbered = false;
    let mut rest = pattern;
    while let Some(first) = rest.chars().next() {
        let kind = |c: char| {
            if c == '#' {
                0
            } else if c.is_alphabetic() {
                1
            } else {
                2
            }
        };
        let end = rest.find(|c| kind(c) != kind(first)).unwrap_or(rest.len());
        let (run, after) = rest.split_at(end);
        match kind(first) {
            0 => {
                out += &format!("{number:0width$}", width = run.len().min(9));
                numbered = true;
            }
            1 => out += &at.spell(run).unwrap_or_else(|| run.to_owned()),
            _ => out += run,
        }
        rest = after;
    }
    // Nothing a file system would refuse, or take for a folder.
    let clean: String = out.chars().map(|c| if c.is_control() || r#"/\:*?"<>|"#.contains(c) { '-' } else { c }).collect();
    let clean = clean.trim().trim_matches('.').trim();
    let name = if clean.is_empty() { "Untitled" } else { clean };
    if numbered || number == 1 { name.to_owned() } else { format!("{name}-{number}") }
}

/// The first name the pattern makes that is not `taken`.
pub fn make(pattern: &str, at: Moment, taken: impl Fn(&str) -> bool) -> String {
    let mut number = 1;
    loop {
        let name = fill_in(pattern, at, number);
        if number == u32::MAX || !taken(&name) {
            return name;
        }
        number += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AT: Moment = Moment { year: 2027, month: 3, day: 9, hour: 14, minute: 5, second: 7 };

    fn free(pattern: &str) -> String {
        make(pattern, AT, |_| false)
    }

    #[test]
    fn patterns_put_the_date_in() {
        assert_eq!(free(DEFAULT), "2027-03-09-Untitled");
        assert_eq!(free("DD.MM.YY sketch"), "09.03.27 sketch");
        assert_eq!(free("YYYYMMDD_HHmmss"), "20270309_140507");
        // Words keep their letters, whatever those spell.
        assert_eq!(free("hammer DDT glass MM"), "hammer DDT glass 03");
        assert_eq!(free("Bild für Åse"), "Bild für Åse");
    }

    #[test]
    fn names_that_are_taken_get_a_number() {
        let used = ["2027-03-09-Untitled", "2027-03-09-Untitled-2", "art 001"];
        let taken = |name: &str| used.contains(&name);
        assert_eq!(make(DEFAULT, AT, taken), "2027-03-09-Untitled-3");
        assert_eq!(make("art ###", AT, taken), "art 002");
        assert_eq!(free("#-YY"), "1-27");
    }

    #[test]
    fn names_are_fit_for_a_file() {
        assert_eq!(free("YYYY/MM/DD: a?"), "2027-03-09- a-");
        assert_eq!(free(""), "Untitled");
        assert_eq!(free(" .. "), "Untitled");
        assert_eq!(make("", AT, |n| n == "Untitled"), "Untitled-2");
        assert_eq!(free("../sketch"), "-sketch");
    }

    #[test]
    fn now_is_a_real_moment() {
        let now = Moment::now();
        assert!(now.year >= 2025 && (1..=12).contains(&now.month) && (1..=31).contains(&now.day) && now.hour < 24);
    }
}
