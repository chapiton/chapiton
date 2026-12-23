//! Reads the title of a release.
//!
//! A stranger wrote it, and nothing says which of its words make it another
//! book. So each word needs a reason to be there: the book explains some of
//! them, the way that releases are made explains others, and one word that is
//! left is enough for a doubt.

use std::ops::{Range, RangeInclusive};

use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

use super::{
    book::{Book, Name, Phrase},
    words::{
        AROUND_LANGUAGES, ARTICLES, BITRATES, BY, CODES, DICTIONARY, DISCS, FORMATS, HOURS,
        JOINERS, LETTERS, MINUTES, NOT_ENGLISH, OF, PARTS, SERIES, SEVERAL, Sense, TO, UNITS,
        USUAL_BITRATES, VOLUMES,
    },
};
use crate::text::fold;

/// The number of a volume in hundredths: there are volumes 2.5.
pub type Number = u32;

/// A name that the catalogue does not know has no more words than this after
/// "read by". "Jean-Paul" is one. A third word may be "sample" or "résumé".
const READER: usize = 2;
/// Years that a book or its recording may have.
const YEARS: Range<u32> = 1500..2040;

/// Why a word is there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Unknown,
    Title,
    /// By its rank in the book.
    Series(usize),
    Author,
    /// The one of the book.
    Narrator,
    OtherNarrator,
    /// Something else that the catalogue says too.
    Known,
    Number,
    Pack,
    /// How the release was made, in words that are used for nothing else.
    Technical,
    /// The same, in words that a title may also have: "The English Garden".
    Ordinary,
}

#[derive(Debug)]
pub struct Word {
    pub text: String,
    /// What is between this word and the one before.
    gap: String,
    pub role: Role,
    in_capitals: bool,
    has_capital: bool,
    /// "NOTAG" and "GhostTeam", but not "Tome".
    has_inner_capital: bool,
    is_sign: bool,
    is_foreign: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Volume,
    Part,
    Disc,
}

#[derive(Debug)]
pub struct Mark {
    pub at: usize,
    pub kind: Kind,
    pub number: Number,
    /// The series that is written beside it.
    pub series: Option<usize>,
}

#[derive(Debug, Default)]
pub struct Text {
    pub words: Vec<Word>,
    pub marks: Vec<Mark>,
    /// Several volumes: where, the first and the last.
    pub ranges: Vec<(usize, Number, Number)>,
    senses: Vec<Sense>,
    /// Those that it names, then those of the words that it uses.
    languages: Vec<&'static str>,
    speaks: Vec<&'static str>,
    kbps: Option<u32>,
    lasts: Vec<RangeInclusive<i64>>,
    /// The end of each "read by".
    readers: Vec<usize>,
    /// It is the title of the book, and not of a release.
    is_of_book: bool,
}

/// Whether it separates more than two words of one name.
fn is_break(gap: &str) -> bool {
    let is_mark = |c: char| !matches!(c, ' ' | '.' | '_' | '-' | '\'' | '’' | '‘' | '@' | '°');
    gap.contains(is_mark) || (gap.contains('-') && gap.chars().count() > 1)
}

pub fn split(text: &str) -> Vec<Word> {
    let (mut words, mut gap, mut raw) = (Vec::new(), String::new(), String::new());
    for c in text.nfkc().chain([' ']) {
        if c.is_alphanumeric() || (is_combining_mark(c) && !raw.is_empty()) {
            raw.push(c);
            continue;
        }
        if !raw.is_empty() {
            words.push(word(&raw, std::mem::take(&mut gap), false));
            raw.clear();
        }
        match c {
            '#' => words.push(word("#", std::mem::take(&mut gap), true)),
            '&' | '+' => words.push(word("&", std::mem::take(&mut gap), true)),
            c => gap.push(c),
        }
    }
    words
}

fn word(raw: &str, gap: String, is_sign: bool) -> Word {
    let folded = fold(raw);
    let is_foreign = NOT_ENGLISH.contains(&folded.as_str());
    let text = match folded.as_str() {
        "and" | "et" | "und" => "&".to_owned(),
        "st" => "saint".to_owned(),
        "ste" => "sainte".to_owned(),
        _ => folded,
    };
    Word {
        is_foreign,
        is_sign: is_sign || text == "&",
        text,
        gap,
        role: Role::Unknown,
        in_capitals: !raw.chars().any(char::is_lowercase),
        has_capital: raw.starts_with(char::is_uppercase),
        has_inner_capital: raw.chars().skip(1).any(char::is_uppercase),
    }
}

/// The words of a name, one after the other. Written so, "Ender's" is also
/// "Enders", and "20 000" is "20000".
pub fn join(words: &[Word]) -> String {
    words.iter().map(|word| word.text.as_str()).collect()
}

fn digits(text: &str) -> Option<u32> {
    let is_number = !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    text.parse().ok().filter(|_| is_number)
}

/// Whether it may be the minutes or the seconds of a clock: "02".
fn is_sixtieth(text: &str) -> bool {
    text.len() == 2 && digits(text).is_some_and(|number| number < 60)
}

/// "t02", with the letters that may come before the number.
fn after_letters<'a>(text: &'a str, letters: &str) -> Option<&'a str> {
    text.strip_prefix(letters).filter(|rest| digits(rest).is_some())
}

impl Text {
    pub fn new(text: &str) -> Self {
        Self { words: split(text), ..Self::default() }
    }

    pub fn of_book(text: &str) -> Self {
        let mut text = Self { is_of_book: true, ..Self::new(text) };
        // "I, Lantern" is one name, and not the first volume of "Lantern".
        let is_letter = LETTERS[0].contains(&text.text(0));
        if is_letter && text.words.get(1).is_some_and(|word| word.gap.trim() == ",") {
            let next = text.words.remove(1);
            text.words[0].text += &next.text;
        }
        text
    }

    pub fn has_genre(text: &str) -> bool {
        let mut text = Self::new(text);
        text.read_words();
        text.senses.contains(&Sense::Genre)
    }

    pub fn text(&self, at: usize) -> &str {
        self.words.get(at).map_or("", |word| word.text.as_str())
    }

    pub fn role(&self, at: usize) -> Option<Role> {
        self.words.get(at).map(|word| word.role)
    }

    pub fn series(&self, at: usize) -> Option<usize> {
        match self.role(at) {
            Some(Role::Series(series)) => Some(series),
            _ => None,
        }
    }

    fn is_unknown(&self, at: usize) -> bool {
        self.role(at) == Some(Role::Unknown)
    }

    /// Whether something ends just before this word. True at both ends.
    fn breaks(&self, at: usize) -> bool {
        at == 0 || self.words.get(at).is_none_or(|word| is_break(&word.gap))
    }

    /// Whether it may be in the same name as the word before: "Durand, Anne".
    fn touches(&self, at: usize) -> bool {
        !self.breaks(at) || self.words.get(at).is_some_and(|word| word.gap.trim() == ",")
    }

    pub fn set(&mut self, range: Range<usize>, role: Role) {
        for word in &mut self.words[range] {
            word.role = role;
        }
    }

    /// Gives this role to every place that says exactly this.
    pub fn claim(&mut self, name: &str, role: Role) -> bool {
        let (mut found, mut at) = (false, 0);
        while at < self.words.len() {
            match self.find(name, role, at) {
                Some(end) => {
                    self.set(at..end, role);
                    (found, at) = (true, end);
                }
                None => at += 1,
            }
        }
        found
    }

    fn find(&self, name: &str, role: Role, start: usize) -> Option<usize> {
        let mut rest = Some(name).filter(|name| !name.is_empty())?;
        let is_person = matches!(role, Role::Author | Role::Narrator);
        for at in start.. {
            if is_person && at > start && !self.touches(at) {
                return None;
            }
            rest = rest.strip_prefix(self.text(at)).filter(|_| self.is_unknown(at))?;
            if rest.is_empty() {
                return Some(at + 1);
            }
        }
        None
    }

    pub fn read_words(&mut self) {
        let mut at = 0;
        while at < self.words.len() {
            at = self.meaning(at).or_else(|| self.measure(at)).unwrap_or(at + 1);
        }
        self.read_codes();
        // It is a constant bitrate, or the format of a comic.
        let has_cbr = self.words.iter().any(|word| word.text == "cbr" && !word.role.is_name());
        if has_cbr && !self.is_audio() {
            self.senses.push(Sense::Comic);
        }
    }

    fn is_audio(&self) -> bool {
        let is_audio = |sense: &Sense| matches!(sense, Sense::Audio | Sense::M4b);
        self.kbps.is_some() || self.senses.iter().any(is_audio)
    }

    /// The longest words of the dictionary that start here.
    fn meaning(&mut self, at: usize) -> Option<usize> {
        if !self.is_unknown(at) {
            return None;
        }
        let first = self.text(at);
        let starts = |words: &str| {
            if !words.starts_with(first) {
                return None;
            }
            let length = words.split(' ').count();
            let is_here = |(rank, word)| self.is_unknown(at + rank) && self.text(at + rank) == word;
            words.split(' ').enumerate().all(is_here).then_some(length)
        };
        let entries = DICTIONARY.iter().filter_map(|(sense, languages, words)| {
            let is_alone = |length: &usize| self.breaks(at) && self.breaks(at + length);
            let is_used = |length: &usize| match sense {
                // "Contes noirs : Horreur" is not "Contes noirs : Policier".
                Sense::Label | Sense::Genre => is_alone(length) && !self.is_of_book,
                _ => true,
            };
            let length = words.iter().filter_map(|words| starts(words)).filter(is_used).max()?;
            Some((length, *sense, *languages))
        });
        let (length, sense, languages) = entries.max_by_key(|entry| entry.0)?;
        let end = at + length;
        let role = match sense {
            Sense::Pack => Role::Pack,
            Sense::Plain | Sense::Language => Role::Ordinary,
            _ => Role::Technical,
        };
        self.set(at..end, role);
        self.senses.push(sense);
        match sense {
            Sense::Language => {
                self.languages.push(languages);
                self.spread(at, end, &[&AROUND_LANGUAGES], Role::Ordinary);
            }
            _ if !languages.is_empty() => self.speaks.push(languages),
            _ => {}
        }
        match sense {
            Sense::ReadBy => self.readers.push(end),
            Sense::Pack => self.spread(at, end, &[&ARTICLES, &SERIES, &JOINERS], Role::Pack),
            _ => {}
        }
        Some(end)
    }

    /// Gives a role to the small words on both sides.
    fn spread(&mut self, start: usize, end: usize, words: &[&[&str]], role: Role) {
        // "EN" may be the name of a language itself.
        let fits = |text: &Self, at: usize| {
            text.is_unknown(at)
                && !(text.words[at].in_capitals && CODES.contains(&text.text(at)))
                && words.iter().any(|words| words.contains(&text.text(at)))
        };
        let mut first = start;
        while first > 0 && !self.breaks(first) && fits(self, first - 1) {
            first -= 1;
        }
        let mut last = end;
        while !self.breaks(last) && fits(self, last) {
            last += 1;
        }
        self.set(first..start, role);
        self.set(end..last, role);
    }

    /// A year, a bitrate, a size, or how long it lasts.
    fn measure(&mut self, at: usize) -> Option<usize> {
        let text = self.text(at);
        let length = text.bytes().take_while(u8::is_ascii_digit).count();
        let mut names = VOLUMES.iter().chain(&PARTS).chain(&DISCS);
        let is_volume =
            at > 0 && self.is_unknown(at - 1) && names.any(|(name, _)| *name == self.text(at - 1));
        // "61 Hours" is the title of a book, and not how long it lasts.
        if length == 0 || !self.is_unknown(at) || is_volume || self.is_of_book {
            return None;
        }
        let (number, glued) = text.split_at(length);
        // "1-5 CD" are five volumes, and "1,2,3 CD" are three.
        let is_joined = matches!(self.words[at].gap.as_str(), "-" | ",");
        if glued.is_empty() && is_joined && self.is_number(at - 1) {
            return None;
        }
        let number = digits(number)?;
        if self.is_year(at) {
            if self.follows_year(at + 1) {
                return None;
            }
            self.set(at..at + 1, Role::Technical);
            return Some(at + 1);
        }
        if let Some(lasts) = self.clock(at) {
            self.lasts.push(lasts);
            self.set(at..at + 3, Role::Technical);
            return Some(at + 3);
        }
        let (unit, mut end) = match glued {
            "" => self.unit(at + 1),
            glued => (glued, at + 1),
        };
        if (unit != "m" || !glued.is_empty())
            && let Some((lasts, end)) = self.lasts(i64::from(number), unit, end)
        {
            self.lasts.push(lasts);
            self.set(at..end, Role::Technical);
            return Some(end);
        }
        let is_unit = match unit {
            // "Les Nuits 2 CD" may be the second volume.
            "cd" => !glued.is_empty() || !self.follows_name(at),
            unit => UNITS.contains(&unit),
        };
        let mut is_bitrate = BITRATES.contains(&unit);
        if is_bitrate && self.words.get(end).is_some_and(|w| w.text == "s" && w.gap == "/") {
            end += 1;
        }
        if !is_unit && !is_bitrate {
            is_bitrate = self.is_usual_bitrate(at);
            end = at + 1;
        }
        if is_bitrate {
            self.kbps = Some(number);
        }
        (is_unit || is_bitrate).then(|| {
            self.set(at..end, Role::Technical);
            end
        })
    }

    /// The least and the most minutes that "12h30" or "750 min" says, and where it
    /// ends. `end` is the end of its first unit.
    fn lasts(&self, number: i64, unit: &str, end: usize) -> Option<(RangeInclusive<i64>, usize)> {
        if MINUTES.contains(&unit) {
            return Some((number..=number, end));
        }
        let glued = unit.strip_prefix('h').map(|rest| rest.trim_end_matches(char::is_alphabetic));
        let minutes = match glued.and_then(digits) {
            Some(minutes) => Some((minutes, end)),
            None if unit == "h" && self.is_bare_minutes(end) => {
                digits(self.text(end)).map(|minutes| (minutes, end + 1))
            }
            None if HOURS.contains(&unit) => self.minutes(end),
            None => return None,
        };
        let hours = number * 60;
        Some(match minutes {
            Some((minutes, end)) => (hours + i64::from(minutes)..=hours + i64::from(minutes), end),
            // "12h" is 12 h 50, or 11 h 40.
            None => (hours - 30..=hours + 59, end),
        })
    }

    /// The end of "12 h 30 min", "12 hours, 30 minutes" and "12 hours and 30 minutes".
    fn minutes(&self, at: usize) -> Option<(u32, usize)> {
        let at = at + usize::from(self.words.get(at).is_some_and(|word| word.is_sign));
        let text = self.text(at);
        let number = text.trim_end_matches(char::is_alphabetic);
        let (unit, end) = match &text[number.len()..] {
            "" => (self.text(at + 1), at + 2),
            unit => (unit, at + 1),
        };
        let is_here = self.touches(at) && self.is_unknown(at) && MINUTES.contains(&unit);
        digits(number).filter(|_| is_here).map(|minutes| (minutes, end))
    }

    /// "02" in "21 h 02", but not "48" in "21 h 48 kbps".
    fn is_bare_minutes(&self, at: usize) -> bool {
        let unit = self.unit(at + 1).0;
        self.is_unknown(at)
            && !self.breaks(at)
            && is_sixtieth(self.text(at))
            && !self.is_usual_bitrate(at)
            && ![&UNITS[..], &BITRATES, &MINUTES].iter().any(|units| units.contains(&unit))
    }

    /// The minutes that "21:02:15" says.
    fn clock(&self, at: usize) -> Option<RangeInclusive<i64>> {
        let is_next = |at: usize| {
            self.words.get(at).is_some_and(|word| word.gap == ":" && is_sixtieth(&word.text))
        };
        let hours = digits(self.text(at)).filter(|_| is_next(at + 1) && is_next(at + 2))?;
        let minutes = i64::from(hours) * 60 + i64::from(digits(self.text(at + 1))?);
        Some(minutes..=minutes + 1)
    }

    fn is_number(&self, at: usize) -> bool {
        self.is_unknown(at) && digits(self.text(at)).is_some()
    }

    fn is_year(&self, at: usize) -> bool {
        let text = self.text(at);
        text.len() == 4 && digits(text).is_some_and(|year| YEARS.contains(&year))
    }

    /// Whether it ends "1939-1949". A release is made in one year, so these are
    /// the years that the book tells.
    fn follows_year(&self, at: usize) -> bool {
        let is_dash = |word: &Word| matches!(word.gap.trim(), "-" | "–" | "—");
        let is_beside = !self.breaks(at) || self.words.get(at).is_some_and(is_dash);
        at > 0 && is_beside && self.is_year(at - 1) && self.is_year(at)
    }

    /// What is after a number that ends before this word: "MB" in "350 MB", and
    /// in "1.2 GB". But "Cendre 2 [chapitres]" does not have two chapters.
    fn unit(&self, at: usize) -> (&str, usize) {
        let beside = |at: usize| if self.breaks(at) { "" } else { self.text(at) };
        let next = self.text(at);
        let decimals = next.bytes().take_while(u8::is_ascii_digit).count();
        let is_decimal = decimals > 0 && self.has_decimals(at);
        match (is_decimal, &next[decimals..]) {
            (true, "") => (beside(at + 1), at + 2),
            (true, unit) => (unit, at + 1),
            (false, _) => (beside(at), at + 1),
        }
    }

    /// Whether this word may be the decimals of the one before. Not when dots
    /// are between all the words: "Saga.2.64kbps".
    fn has_decimals(&self, at: usize) -> bool {
        let gap = |at: usize| self.words.get(at).map(|word| word.gap.as_str());
        matches!(gap(at), Some("." | ",")) && at > 0 && gap(at - 1) != Some(".")
    }

    /// Whether it is just after the title or the series, without a mark.
    fn follows_name(&self, at: usize) -> bool {
        !self.breaks(at) && self.role(at - 1).is_some_and(Role::is_name)
    }

    /// "MP3 64". After the title, it may be the number of a volume.
    fn is_usual_bitrate(&self, at: usize) -> bool {
        let is_format = |at: usize| FORMATS.contains(&self.text(at));
        USUAL_BITRATES.contains(&self.text(at))
            && (is_format(at + 1) || at.checked_sub(1).is_some_and(is_format))
            && !self.follows_name(at)
    }

    /// "[EN]" and "EN.MP3".
    fn read_codes(&mut self) {
        // In a title that is all in capitals, they are words like the others.
        let is_mixed = self.words.iter().any(|word| word.text.len() > 2 && !word.in_capitals);
        for at in 0..self.words.len() {
            let is_technical = |at: usize| self.role(at).is_some_and(Role::is_technical);
            let is_beside = is_technical(at + 1) || at.checked_sub(1).is_some_and(is_technical);
            let is_here = self.is_unknown(at)
                && self.words[at].in_capitals
                && (is_beside || (self.breaks(at) && self.breaks(at + 1)));
            let code = CODES.iter().find(|code| is_here && is_mixed && **code == self.text(at));
            if let Some(code) = code {
                self.languages.push(code);
                self.words[at].role = Role::Ordinary;
            }
        }
    }

    pub fn read_numbers(&mut self, title_series: Option<usize>) {
        let mut at = 0;
        while at < self.words.len() {
            at = self.read_number(at, title_series).unwrap_or(at + 1);
        }
    }

    fn read_number(&mut self, at: usize, title_series: Option<usize>) -> Option<usize> {
        let named = self.named_number(at);
        let is_named = named.is_some();
        let (mut kind, languages, number, mut end) = match named {
            Some(named) => named,
            None => {
                let (number, end) = self.number(at, false)?;
                let is_count =
                    self.role(end) == Some(Role::Pack) || SEVERAL.contains(&self.text(end));
                if is_count {
                    self.set(at..end, Role::Pack);
                    return Some(end);
                }
                (Kind::Volume, "", number, end)
            }
        };
        let total = self.total(number, end);
        if let Some(after) = total {
            kind = if is_named { kind } else { Kind::Part };
            end = after;
        }
        let mut last = number;
        while let Some((next, after)) = self.next_in_range(last, end) {
            (last, end) = (next, after);
        }
        let series = |role: Role| match role {
            Role::Series(series) => Some(series),
            Role::Title => title_series,
            _ => None,
        };
        let sides = [at.checked_sub(1).and_then(|at| self.role(at)), self.role(end)];
        // "Zoé Marin : 3 jours" is not the third volume.
        let starts_title = self.is_of_book
            && self.breaks(at)
            && !self.breaks(end)
            && !sides[1].is_some_and(Role::is_name);
        let is_beside = !starts_title && sides.iter().flatten().any(|role| role.is_name());
        // A release may end with any number, but "Les Nuits 2" is a second volume.
        let is_alone = self.breaks(end) && (self.breaks(at) || self.is_of_book);
        if !(is_named || total.is_some() || last > number || is_beside || is_alone) {
            return None;
        }
        if kind == Kind::Disc {
            self.senses.push(Sense::Disc);
        } else if last > number {
            self.ranges.push((at, number, last));
        } else {
            let series = sides.into_iter().flatten().find_map(series);
            self.marks.push(Mark { at, kind, number, series });
        }
        if !languages.is_empty() {
            self.speaks.push(languages);
        }
        self.set(at..end, Role::Number);
        Some(end)
    }

    /// "Tome 2", "T02", "Book One", "#3".
    fn named_number(&self, at: usize) -> Option<(Kind, &'static str, Number, usize)> {
        if !self.is_unknown(at) {
            return None;
        }
        let volumes = VOLUMES.iter().map(|name| (Kind::Volume, name));
        let names = volumes.chain(PARTS.iter().map(|name| (Kind::Part, name)));
        let mut names = names.chain(DISCS.iter().map(|name| (Kind::Disc, name)));
        names.find_map(|(kind, (name, languages))| {
            let (number, end) = match self.text(at) {
                text if text == *name => self.number(at + 1, name.len() > 2)?,
                text => {
                    let number =
                        digits(after_letters(text, name)?).filter(|number| *number < 1000)?;
                    self.decimals(number, at + 1)
                }
            };
            Some((kind, *languages, number, end))
        })
    }

    /// `is_named` when the word before says that it is a number.
    fn number(&self, at: usize, is_named: bool) -> Option<(Number, usize)> {
        if !self.is_unknown(at) {
            return None;
        }
        let text = self.text(at);
        if let Some(number) = digits(text).filter(|_| text.len() <= 3) {
            return Some(self.decimals(number, at + 1));
        }
        let is_after_name =
            at.checked_sub(1).and_then(|at| self.role(at)).is_some_and(Role::is_name);
        let lists = match is_named {
            true => &LETTERS[..],
            // "Saga II", but not "Saga One".
            false if is_after_name || self.is_of_book || self.breaks(at) => &LETTERS[..1],
            false => &[],
        };
        let rank = lists.iter().find_map(|list| list.iter().position(|number| *number == text))?;
        Some(((rank as u32 + 1) * 100, at + 1))
    }

    /// "2.5", where "2" ends before `end`. But "1,2,3" are three volumes.
    fn decimals(&self, whole: u32, end: usize) -> (Number, usize) {
        let is_list = || {
            let is_joined = |word: &Word| matches!(word.gap.as_str(), "." | ",");
            self.words.get(end + 1).is_some_and(is_joined) && digits(self.text(end + 1)).is_some()
        };
        let tenths = digits(self.text(end)).filter(|_| {
            let word = &self.words[end];
            word.text.len() == 1 && self.is_unknown(end) && self.has_decimals(end) && !is_list()
        });
        match tenths {
            Some(tenths) => (whole * 100 + tenths * 10, end + 1),
            None => (whole * 100, end),
        }
    }

    /// The end of "1 of 5" and "1/5", but not of a date.
    fn total(&self, number: Number, at: usize) -> Option<usize> {
        let is_slash = |at: usize| self.words.get(at).is_some_and(|word| word.gap.trim() == "/");
        let start = match OF.contains(&self.text(at)) {
            true => at + 1,
            false if is_slash(at) => at,
            false => return None,
        };
        let (total, end) = self.number(start, false)?;
        (total >= number && digits(self.text(start)).is_some() && !is_slash(end)).then_some(end)
    }

    /// The end of "1-5", "1 à 5", "T01-T05", "1, 2, 3" and "1.2.3".
    fn next_in_range(&self, last: Number, at: usize) -> Option<(Number, usize)> {
        let gap = &self.words.get(at)?.gap;
        let is_mark = matches!(gap.trim_matches([' ', '_', '.']), "-" | "–" | "—" | ",");
        // "10.05.12" says how long it lasts.
        let is_dot = gap == "." && self.text(at).len() == 1;
        let start = match TO.contains(&self.text(at)) {
            true => at + 1,
            false if is_mark || is_dot => at,
            false => return None,
        };
        let (number, end) = match self.named_number(start) {
            Some((_, _, number, end)) => (number, end),
            None => self.number(start, true).filter(|_| {
                let text = self.text(start);
                digits(text).is_some() || LETTERS[0].contains(&text)
            })?,
        };
        (number > last).then_some((number, end))
    }

    /// The names after "read by". One that does not end where something else
    /// starts may hold the words of a title.
    fn read_readers(&mut self, narrators: &[Name]) {
        for start in std::mem::take(&mut self.readers) {
            let mut end = start;
            while self.is_unknown(end) && (end == start || !self.breaks(end)) {
                end += 1;
            }
            let has_number = (start..end).any(|at| digits(self.text(at)).is_some());
            let ends = self.breaks(end) || !self.role(end).is_some_and(Role::is_name);
            let hyphens = (start + 1..end).filter(|at| self.words[*at].gap == "-").count();
            // Some write "-" instead of every space.
            let length = end - start - usize::from(hyphens == 1);
            if ends && !has_number && (1..=READER).contains(&length) {
                let words = &self.words[start..end];
                let is_wanted = narrators.iter().any(|name| {
                    words.iter().any(|word| Some(&word.text) == name.last())
                        && words.iter().all(|word| name.has(&word.text))
                });
                let role = if is_wanted { Role::Narrator } else { Role::OtherNarrator };
                self.set(start..end, role);
            }
        }
    }

    /// Looks for the last names, with what is known of the first names around.
    /// Gives whether one of the authors is there.
    fn read_authors(&mut self, authors: &[Name]) -> bool {
        let mut is_found = self.words.iter().any(|word| word.role == Role::Author);
        for name in authors {
            for at in 0..self.words.len() {
                if !self.is_unknown(at) || Some(&self.words[at].text) != name.last() {
                    continue;
                }
                let belongs = |at: usize| self.is_unknown(at) && name.has(self.text(at));
                let (mut start, mut end) = (at, at + 1);
                while start > 0 && self.touches(start) && belongs(start - 1) {
                    start -= 1;
                }
                while self.touches(end) && belongs(end) {
                    end += 1;
                }
                let is_stranger = |at: usize| {
                    self.is_unknown(at)
                        && !self.words[at].is_sign
                        && !BY.iter().any(|(word, _)| *word == self.text(at))
                };
                let has_other_name = (start > 0 && self.touches(start) && is_stranger(start - 1))
                    || (self.touches(end) && is_stranger(end));
                let is_alone = end - start == 1 && name.0.len() > 1;
                // "Paul Durand" is not Anne Durand.
                if is_alone && has_other_name {
                    continue;
                }
                // "Le Vent noir" is not by Anne Noir.
                let is_title = |at: usize| self.role(at) == Some(Role::Title);
                let is_in_title = (!self.breaks(start) && is_title(start - 1))
                    || (!self.breaks(end) && is_title(end));
                is_found |= !(is_alone && is_in_title);
                self.set(start..end, Role::Author);
            }
        }
        for at in 1..self.words.len() {
            let is_first = self.role(at) == Some(Role::Author) && self.is_unknown(at - 1);
            let by = BY.iter().find(|(word, _)| is_first && *word == self.text(at - 1));
            if let Some((_, language)) = by {
                self.words[at - 1].role = Role::Technical;
                self.speaks.extend(Some(*language).filter(|language| !language.is_empty()));
            }
        }
        is_found
    }

    /// "Le cycle de" before the name of a series, "series" after it. Gives
    /// whether all of the names of the book are used in this way.
    pub fn read_series_words(&mut self, title_series: Option<usize>) -> bool {
        let is_series = |role: Role| match role {
            Role::Title => title_series.is_some(),
            role => matches!(role, Role::Series(_)),
        };
        let small = [&ARTICLES[..], &JOINERS, &SERIES].concat();
        let mut titles = Vec::new();
        for name in self.runs(is_series) {
            let mut start = name.start;
            while start > 0
                && !self.breaks(start)
                && self.is_unknown(start - 1)
                && small.contains(&self.text(start - 1))
            {
                start -= 1;
            }
            let says = |text: &Self, at: usize| SERIES.contains(&text.text(at));
            let is_led = (start..name.start).any(|at| says(self, at));
            let is_after_number = start > 0 && self.role(start - 1) == Some(Role::Number);
            let is_title = self.role(name.start) == Some(Role::Title);
            // "Le Jour des Royaumes" and "Le Jour et les Royaumes" are not "Le Jour".
            let is_linked = start > 0
                && !self.breaks(start)
                && (self.words[start - 1].is_sign
                    || self.role(start - 1) == Some(Role::Title)
                        && JOINERS.contains(&self.text(start)));
            let is_followed =
                !self.breaks(name.end) && self.is_unknown(name.end) && says(self, name.end);
            // "The Lantern Series", but "The Lantern" alone may not be "Lantern".
            let has_article = is_followed && ARTICLES.contains(&self.text(start));
            let is_article = name.start - start == 1 && !is_linked && (!is_title || has_article);
            if is_led || is_after_number || is_article {
                self.set(start..name.start, Role::Known);
            }
            if is_followed {
                self.words[name.end].role = Role::Known;
            }
            if is_title {
                titles.push(is_led || is_followed);
            }
        }
        !titles.is_empty() && titles.into_iter().all(|is_used| is_used)
    }

    /// Where words of one role follow each other.
    pub fn runs(&self, wanted: impl Fn(Role) -> bool) -> Vec<Range<usize>> {
        let mut runs: Vec<Range<usize>> = Vec::new();
        for (at, word) in self.words.iter().enumerate().filter(|(_, word)| wanted(word.role)) {
            match runs.last_mut() {
                Some(run) if run.end == at && self.words[at - 1].role == word.role => run.end += 1,
                _ => runs.push(at..at + 1),
            }
        }
        runs
    }

    /// The name of a series, with the small words that the title has before it.
    pub fn with_small_words(&self, name: Range<usize>) -> Range<usize> {
        let mut start = name.start;
        let is_small = |text: &str| ARTICLES.contains(&text) || JOINERS.contains(&text);
        while start > 0 && !self.breaks(start) && is_small(self.text(start - 1)) {
            start -= 1;
        }
        // "de" is not a part of "Le cycle de la Tour".
        if start > 0 && !self.breaks(start) && SERIES.contains(&self.text(start - 1)) {
            start += usize::from(JOINERS.contains(&self.text(start)));
        }
        start..name.end
    }

    /// "MP3-TEAM": the name of who made it comes last.
    fn read_team(&mut self) {
        let Some(last) = self.words.len().checked_sub(1).filter(|last| *last > 0) else { return };
        // Some write "-" instead of every space. Then it says nothing.
        let is_space = |at: usize| self.words[at].gap == "-" && self.role(at) != self.role(at - 1);
        let is_team = self.is_unknown(last)
            && self.words[last].gap == "-"
            && self.words[last].has_inner_capital
            && self.words[last].text.len() > 2
            && self.role(last - 1).is_some_and(Role::is_technical)
            && !(1..last).any(is_space);
        if is_team {
            self.words[last].role = Role::Technical;
        }
    }

    /// "La trilogie du sel", where a series alone may also be its first volume.
    fn names_series_alone(&self) -> bool {
        let says = |word: &Word| {
            let is_pack = |(sense, _, words): &(Sense, _, &[&str])| {
                *sense == Sense::Pack && words.contains(&word.text.as_str())
            };
            SERIES.contains(&word.text.as_str()) || DICTIONARY.iter().any(is_pack)
        };
        let has = |role: Role| self.words.iter().any(|word| word.role == role);
        let is_series = |word: &&Word| matches!(word.role, Role::Series(_));
        !has(Role::Title) && self.words.iter().filter(is_series).any(says)
    }

    /// "Cendre / Cendre et Braise": the first volume of a series often has the
    /// name of the series.
    pub fn has_two_books(&self) -> bool {
        let names = self.runs(Role::is_name);
        names.windows(2).any(|pair| {
            let (end, start) = (pair[0].end, pair[1].start);
            let is_list = match start - end {
                0 => self.words[start].gap.contains(['/', ',']),
                1 => self.words[end].is_sign,
                _ => false,
            };
            is_list && self.role(end - 1) != self.role(start)
        })
    }

    pub fn is_left(&self, at: usize) -> bool {
        self.is_unknown(at) && !self.words[at].is_sign
    }

    /// Whether the title is there alone between two marks. Then what is beside it
    /// elsewhere may be the name of its series.
    fn has_title_alone(&self) -> bool {
        let is_title = |at: usize| self.role(at) == Some(Role::Title);
        self.segments().into_iter().any(|mut range| range.all(is_title))
    }

    /// "Paul Petit", which has two words with a capital between two marks, but
    /// not "[Inédit]".
    fn names_somebody(&self) -> bool {
        let is_name = |at: &usize| self.is_left(*at) && self.words[*at].has_capital;
        self.segments().into_iter().any(|range| range.filter(is_name).count() > 1)
    }

    /// Whether a word that nothing explains is beside the title, without a mark
    /// between them: "Les Nuits" is in "Les Nuits blanches".
    fn has_longer_title(&self) -> bool {
        let is_sign = |at: usize| self.words.get(at).is_some_and(|word| word.is_sign);
        (0..self.words.len()).filter(|at| self.role(*at) == Some(Role::Title)).any(|at| {
            let mut before = at;
            while before > 0 && !self.breaks(before) && is_sign(before - 1) {
                before -= 1;
            }
            let mut after = at + 1;
            while !self.breaks(after) && is_sign(after) {
                after += 1;
            }
            let is_led = before > 0
                && !self.breaks(before)
                && (self.is_left(before - 1) || self.role(before - 1) == Some(Role::Ordinary));
            is_led || (!self.breaks(after) && self.is_left(after))
        })
    }

    /// The parts of a text between its marks.
    pub fn segments(&self) -> Vec<Range<usize>> {
        let mut segments = Vec::new();
        let mut start = 0;
        for at in 1..=self.words.len() {
            if self.breaks(at) {
                segments.push(start..at);
                start = at;
            }
        }
        segments
    }
}

impl Role {
    fn is_name(self) -> bool {
        matches!(self, Self::Title | Self::Series(_))
    }

    pub fn is_technical(self) -> bool {
        matches!(self, Self::Technical | Self::Ordinary)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Title {
    Missing,
    /// Only its first part.
    Cut,
    Whole,
    /// Other words are beside it.
    Longer,
}

/// What the title of a release says about one book.
#[derive(Debug)]
pub struct Reading {
    pub title: Title,
    pub has_author: bool,
    /// Whether it may name somebody who is not in the book.
    pub has_stranger: bool,
    pub has_series: bool,
    /// The number, and the one that the book has in the series beside it.
    pub volumes: Vec<(Number, Option<Number>)>,
    pub parts: Vec<Number>,
    /// Of several volumes.
    pub ranges: Vec<(Number, Number)>,
    pub is_pack: bool,
    /// Some words have no reason to be there.
    pub is_unclear: bool,
    pub senses: Vec<Sense>,
    pub is_audio: bool,
    pub languages: Vec<&'static str>,
    pub speaks: Vec<&'static str>,
    pub is_foreign: bool,
    pub kbps: Option<u32>,
    /// The least and the most minutes, for each time that it says how long it lasts.
    pub lasts: Vec<RangeInclusive<i64>>,
    /// Whether the reader is the one of the book, if it names one.
    pub narrator: Option<bool>,
}

impl Reading {
    pub fn new(title: &str, book: &Book) -> Self {
        let mut text = Text::new(title);
        let title = text.read_names(book);
        text.read_words();
        // Not before: "[Roman policier]" is one genre.
        for label in &book.labels {
            text.claim(label, Role::Known);
        }
        text.read_numbers(book.title_series);
        text.read_readers(&book.narrators);
        let has_author = text.read_authors(&book.authors);
        let is_series = text.read_series_words(book.title_series);
        text.read_team();

        let has = |role: Role| text.words.iter().any(|word| word.role == role);
        let is_longer = text.has_longer_title();
        let is_unclear = is_longer || (0..text.words.len()).any(|at| text.is_left(at));
        let has_series = text.words.iter().any(|word| matches!(word.role, Role::Series(_)));
        // "La saga des Nuits" is all of it, unless one volume is named.
        let is_all_of_it = (is_series || text.names_series_alone()) && text.marks.is_empty();
        let volumes = text.marks.iter().filter(|mark| mark.kind == Kind::Volume);
        let parts = text.marks.iter().filter(|mark| mark.kind == Kind::Part);
        let number = |series: Option<usize>| series.and_then(|series| book.series[series].number);
        Self {
            title: match title {
                Title::Whole | Title::Cut if is_longer && !text.has_title_alone() => Title::Longer,
                title => title,
            },
            has_author,
            has_stranger: text.names_somebody(),
            has_series,
            volumes: volumes.map(|mark| (mark.number, number(mark.series))).collect(),
            parts: parts.map(|mark| mark.number).collect(),
            ranges: text.ranges.iter().map(|(_, first, last)| (*first, *last)).collect(),
            is_pack: has(Role::Pack)
                || !text.ranges.is_empty()
                || is_all_of_it
                || (text.has_two_books() && !book.is_like_two),
            is_unclear,
            is_foreign: text.words.iter().any(|word| {
                let is_person =
                    matches!(word.role, Role::Author | Role::Narrator | Role::OtherNarrator);
                word.is_foreign && !is_person
            }),
            narrator: has(Role::Narrator)
                .then_some(true)
                .or_else(|| has(Role::OtherNarrator).then_some(false)),
            is_audio: text.is_audio(),
            senses: text.senses,
            languages: text.languages,
            speaks: text.speaks,
            kbps: text.kbps,
            lasts: text.lasts,
        }
    }
}

impl Text {
    /// Finds everything that the book explains. The longest names first: a title
    /// may be a word of a series or of a name.
    fn read_names(&mut self, book: &Book) -> Title {
        let mut names = Vec::new();
        for (rank, phrase) in book.title.iter().enumerate() {
            let forms = [Some(&phrase.whole), phrase.short.as_ref()];
            let forms = forms.into_iter().flatten().cloned();
            names.extend(forms.map(|name| (name, Role::Title, Some(rank))));
        }
        names.extend(book.series_names().into_iter().map(|(name, role)| (name, role, None)));
        for (people, role) in [(&book.authors, Role::Author), (&book.narrators, Role::Narrator)] {
            // A last name alone is not enough here.
            let full = people.iter().filter(|name| name.0.len() > 1 || role == Role::Author);
            names.extend(full.flat_map(Name::orders).map(|name| (name, role, None)));
        }
        names.extend(book.known.iter().map(|name| (name.clone(), Role::Known, None)));
        names.sort_by_key(|(name, ..)| std::cmp::Reverse(name.len()));

        let mut found = vec![false; book.title.len()];
        for (name, role, phrase) in names {
            let is_here = self.claim(&name, role);
            if let Some(phrase) = phrase {
                found[phrase] |= is_here;
            }
        }
        let has_series = self.words.iter().any(|word| matches!(word.role, Role::Series(_)));
        for (phrase, found) in book.title.iter().zip(&mut found) {
            if has_series {
                *found |= phrase.after_series.iter().any(|rest| self.claim(rest, Role::Title));
            }
        }
        // "Nuits, Les".
        for at in 1..self.words.len() {
            let is_article = |phrase: &Phrase| {
                let short = phrase.short.as_ref();
                short.is_some_and(|short| format!("{}{short}", self.text(at)) == phrase.whole)
            };
            let is_moved = self.role(at - 1) == Some(Role::Title)
                && self.is_unknown(at)
                && self.breaks(at)
                && self.breaks(at + 1)
                && book.title.iter().any(is_article);
            if is_moved {
                self.words[at].role = Role::Title;
            }
        }
        match found.iter().filter(|found| **found).count() {
            0 => Title::Missing,
            count if count == found.len() => Title::Whole,
            _ => Title::Cut,
        }
    }
}
