//! Which release is the right one for a book. Nothing here reads the network or
//! the database.
//!
//! A wrong book is worse than no book. So a release is `Good` only when nothing
//! speaks against it: its title says the book, the author and nothing that
//! nobody can explain, and its size may be the one of this recording.

mod book;
mod title;
mod words;

use std::{cmp::Reverse, collections::HashMap, ops::RangeInclusive};

pub(super) use self::book::Book;
use self::{
    book::language,
    title::{Number, Reading, Title},
    words::Sense,
};
use super::Wanted;
use crate::services::prowlarr::Release;

/// In kbit/s. Nobody can listen to less, so it is not the whole book.
const LEAST: i64 = 20;
/// No spoken book needs more: something else is with it.
const MOST: i64 = 400;
/// Where a voice sounds good and the files stay small.
const GOOD: RangeInclusive<i64> = 48..=160;
/// The bitrate that a title says may be this many times the one of the files,
/// or the opposite: some readers are slow, and files also hold pictures.
const DIFFERENCE: i64 = 2;
/// How long a book lasts at least, when the catalogue does not say it.
const SHORTEST_MS: i64 = 30 * 60 * 1000;
/// In parts of a hundred, and the least of all. Files are accepted with the same, in
/// `shelve::check`.
const SHORTER: i64 = 3;
const LONGER: i64 = 5;
const MINUTE_MS: i64 = 60 * 1000;
/// With as many people who share it, a release comes fast.
const MANY_SEEDERS: i64 = 5;

/// The reason that `rank` looks at again, once it knows the other releases.
const PACK: &str = "pack";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Verdict {
    /// The only one that is taken without a person.
    Good,
    Doubtful,
    Wrong,
}

#[derive(Debug)]
pub struct Ranked {
    pub release: Release,
    pub verdict: Verdict,
    /// Words that the page turns into sentences. First those that speak against
    /// the release, then those that only describe it.
    pub reasons: Vec<&'static str>,
}

/// From the best to the worst.
pub fn rank(book: &Wanted, releases: Vec<Release>) -> Vec<Ranked> {
    let wanted = Book::new(book);
    let read = |release: Release| (Reading::new(&release.title, &wanted), release);
    let releases: Vec<_> = releases.into_iter().map(read).collect();

    // What each site speaks when it does not name the language.
    let mut habits: HashMap<i64, Vec<&str>> = HashMap::new();
    for (reading, release) in releases.iter().filter(|(reading, _)| reading.languages.is_empty()) {
        habits.entry(release.indexer_id).or_default().extend(&reading.speaks);
    }
    let judge = |(reading, release): (Reading, Release)| {
        let habits = habits.get(&release.indexer_id).map_or(&[][..], Vec::as_slice);
        let mut opinion = Opinion::default();
        opinion.read_kind(&reading);
        opinion.read_name(&wanted, &reading);
        opinion.read_volume(&wanted, &reading);
        opinion.read_language(&wanted, &reading, &language(&release.site_language), habits);
        opinion.read_duration(book.duration_ms, &reading);
        opinion.read_size(book.duration_ms, &reading, &release);
        opinion.describe(book.duration_ms, &reading, &release);
        (opinion, release)
    };
    let mut judged: Vec<_> = releases.into_iter().map(judge).collect();
    // All the volumes at once are a choice only when there is no other one.
    if judged.iter().any(|(opinion, _)| opinion.verdict == Verdict::Good) {
        for (opinion, _) in &mut judged {
            if opinion.reasons.contains(&PACK) {
                opinion.verdict = Verdict::Wrong;
            }
        }
    }
    judged.sort_by_cached_key(|(opinion, release)| {
        let seeders = Reverse(release.seeders.unwrap_or(0));
        (opinion.verdict, opinion.against, opinion.taste, seeders, release.key.clone())
    });
    let ranked = |(mut opinion, release): (Opinion, Release)| {
        // Nobody needs to know what is good in it.
        if opinion.verdict == Verdict::Wrong {
            opinion.reasons.truncate(opinion.against);
        }
        Ranked { release, verdict: opinion.verdict, reasons: opinion.reasons }
    };
    judged.into_iter().map(ranked).collect()
}

/// What an album, a file or a folder says of the book in its name. The worst is
/// the last one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Says {
    /// It names no book: only a person, or how the file was made.
    Nothing,
    ThisBook,
    /// A part of the title, one disc or an extract: this book, but maybe not all
    /// of it.
    Less,
    Doubt,
    /// The series with the number of another volume, and not the title.
    AnotherVolume,
    AnotherTitle,
}

/// Reads such a name as `rank` reads the title of a release. But a file has other
/// tags, so an author or a language that is missing here says nothing. The
/// duration is the one of the book, or 0.
pub(super) fn says(name: &str, book: &Book, duration_ms: i64) -> Says {
    let reading = Reading { has_author: true, ..Reading::new(name, book) };
    let mut opinion = Opinion::default();
    opinion.read_kind(&reading);
    opinion.read_name(book, &reading);
    opinion.read_volume(book, &reading);
    opinion.read_duration(duration_ms, &reading);
    // A translation is often as long as the book.
    let is_wanted = |languages: &&str| languages.split(' ').any(|one| one == book.language);
    if !book.language.is_empty() && !reading.languages.iter().all(is_wanted) {
        opinion.doubt("other_language");
    }
    // How long the files are tells whether they are all of it. "other_title" is
    // also the reason when there is no title.
    let is_less = |reason: &&str| match *reason {
        "other_title" | "title_cut" | "maybe_incomplete" | "abridged" => true,
        // "Audiobook" does not have the number of the second volume either.
        "volume_missing" => reading.title == Title::Missing,
        _ => false,
    };
    let is_only_less = reading.parts.is_empty() && opinion.reasons.iter().all(is_less);
    // "Autobiography" and "Roman" are titles when nothing else is.
    let is_genre = |sense: &Sense| matches!(sense, Sense::Genre | Sense::Label);
    let is_nothing = is_only_less && !reading.senses.iter().any(is_genre);
    let is_another_volume = opinion.reasons.contains(&"other_volume");
    match (reading.title, opinion.verdict) {
        (_, Verdict::Good) => Says::ThisBook,
        (Title::Missing, _) if reading.has_series && is_another_volume => Says::AnotherVolume,
        (Title::Missing, _) if reading.is_unclear => Says::AnotherTitle,
        (Title::Missing, _) if is_nothing && !reading.has_series => Says::Nothing,
        (Title::Missing, _) => Says::Doubt,
        (_, Verdict::Wrong) => Says::AnotherTitle,
        (_, Verdict::Doubtful) if is_only_less => Says::Less,
        (_, Verdict::Doubtful) => Says::Doubt,
    }
}

struct Opinion {
    verdict: Verdict,
    reasons: Vec<&'static str>,
    /// How many of the reasons speak against it.
    against: usize,
    /// Between two that are right, the smallest is the best.
    taste: [u8; 6],
}

impl Default for Opinion {
    fn default() -> Self {
        Self { verdict: Verdict::Good, reasons: Vec::new(), against: 0, taste: [0; 6] }
    }
}

impl Opinion {
    fn doubt(&mut self, reason: &'static str) {
        self.speak_against(Verdict::Doubtful, reason);
    }

    fn refuse(&mut self, reason: &'static str) {
        self.speak_against(Verdict::Wrong, reason);
    }

    fn speak_against(&mut self, verdict: Verdict, reason: &'static str) {
        self.verdict = self.verdict.max(verdict);
        if !self.reasons.contains(&reason) {
            self.reasons.push(reason);
            self.against += 1;
        }
    }

    /// Something that has the same name, and is not an audiobook.
    fn read_kind(&mut self, reading: &Reading) {
        for sense in &reading.senses {
            match sense {
                Sense::Film => self.refuse("film"),
                Sense::Music => self.refuse("music"),
                Sense::Comic => self.refuse("comic"),
                Sense::Ebook if reading.is_audio => self.doubt("with_ebook"),
                Sense::Ebook => self.refuse("ebook"),
                Sense::Abridged => self.doubt("abridged"),
                Sense::Disc => self.doubt("maybe_incomplete"),
                Sense::Dramatized => self.doubt("dramatized"),
                Sense::Machine => self.doubt("machine_voice"),
                _ => {}
            }
        }
    }

    /// The whole title, the author, and no other word.
    fn read_name(&mut self, book: &Book, reading: &Reading) {
        let has_number = reading.volumes.iter().any(|(number, _)| book.volumes.contains(number));
        let is_series_alone =
            reading.has_series && reading.volumes.is_empty() && !reading.is_unclear;
        match reading.title {
            Title::Whole => {}
            Title::Cut => self.doubt("title_cut"),
            // "Saga, tome 2" without the title of the volume, or the whole saga.
            Title::Missing if has_number && !reading.is_unclear => self.doubt("title_missing"),
            Title::Missing if reading.has_series && reading.is_pack => {}
            // "The Lantern", for "The Lantern: A Story of Salt".
            Title::Missing if book.may_be_cut && is_series_alone => self.doubt("title_cut"),
            Title::Missing | Title::Longer => self.refuse("other_title"),
        }
        match (reading.has_author, reading.has_stranger) {
            (true, _) => {}
            (false, false) => self.doubt("author_missing"),
            (false, true) => self.refuse("other_author"),
        }
        // The genre of the book itself is not one of the senses.
        let has_other_genre = book.has_genre && reading.senses.contains(&Sense::Genre);
        if reading.is_unclear || has_other_genre {
            self.doubt("unknown_words");
        }
    }

    fn read_volume(&mut self, book: &Book, reading: &Reading) {
        let is_right = |(number, in_series): &&(Number, Option<Number>)| match in_series {
            // "Sector 51" may be the second volume of "Sector".
            Some(expected) => expected == number || book.needed == Some(*number),
            None => book.volumes.contains(number),
        };
        let right = reading.volumes.iter().filter(is_right).count();
        let is_another = right == 0 && !reading.volumes.is_empty() && !book.volumes.is_empty();
        if reading.is_pack && !book.is_pack {
            let holds = |(first, last): &(_, _)| {
                book.volumes.is_empty() || book.volumes.iter().any(|n| (first..=last).contains(&n))
            };
            if is_another || !reading.ranges.iter().all(holds) {
                self.refuse("other_volume");
            }
            return self.doubt(PACK);
        }
        // "L'intégrale", "L'intégrale 2" and "Tomes 1 à 5": nobody writes in the
        // same way which volumes it holds.
        if book.is_pack {
            self.doubt("maybe_incomplete");
        }
        if is_another {
            self.refuse("other_volume");
        } else if right == 0 && !reading.volumes.is_empty() {
            self.doubt("volume_unknown");
        } else if right < reading.volumes.len() {
            // "T1 T2 T3".
            self.doubt(PACK);
        }
        for part in &reading.parts {
            match book.part {
                Some(expected) if expected == *part => {}
                Some(_) => self.refuse("other_volume"),
                None => self.doubt("maybe_incomplete"),
            }
        }
        let says = |needed| reading.volumes.iter().any(|(number, _)| *number == needed);
        // "The Lantern: A Story of Salt" is how people write the first volume.
        let is_shared = book.may_be_shared && reading.has_series && reading.volumes.is_empty();
        let is_missing = is_shared
            || book.needed.is_some_and(|needed| !says(needed))
            || (book.part.is_some() && reading.parts.is_empty());
        if is_missing && !reading.is_pack {
            self.doubt("volume_missing");
        }
    }

    /// `site` is the language of the site, and `habits` those of its releases
    /// that do not name theirs. What the title says comes first.
    fn read_language(&mut self, book: &Book, reading: &Reading, site: &str, habits: &[&str]) {
        let wanted = book.language.as_str();
        let is_wanted = |languages: &&str| languages.split(' ').any(|one| one == wanted);
        if !reading.languages.is_empty() {
            let is_other = !reading.languages.iter().any(|one| is_wanted(one) || *one == "?");
            if is_other && !wanted.is_empty() {
                self.refuse("other_language");
            } else if !reading.languages.iter().all(is_wanted) {
                self.doubt("maybe_other_language");
            }
            return;
        }
        if wanted.is_empty() {
            return;
        }
        if !reading.speaks.is_empty() {
            if !reading.speaks.iter().all(is_wanted) {
                self.doubt("maybe_other_language");
            }
            return;
        }
        // Prowlarr gives English to the sites that hold every language.
        if !matches!(site, "" | "en") {
            if site != wanted {
                self.doubt("maybe_other_language");
            }
            return;
        }
        // Nothing says it. Then it is in English, unless its title is not.
        let is_foreign = book.is_foreign || reading.is_foreign;
        let is_right = match wanted {
            "en" => !is_foreign && (book.is_english || habits.iter().all(is_wanted)),
            _ => is_foreign,
        };
        if !is_right {
            self.doubt("language_unknown");
        }
    }

    /// "Jack Rider - 61 Hours" says how long it lasts, or is the title of another book.
    fn read_duration(&mut self, duration_ms: i64, reading: &Reading) {
        // How long all the volumes last says nothing of this one.
        if reading.is_pack || reading.lasts.is_empty() {
            return;
        }
        if duration_ms <= 0 {
            // Nobody knows how long the book lasts, so nothing tells which one it is.
            return self.doubt("duration_unknown");
        }
        let tolerance = |part: i64| MINUTE_MS.max(duration_ms / 100 * part);
        let shortest = duration_ms - tolerance(SHORTER);
        let longest = duration_ms + tolerance(LONGER);
        let is_close = |lasts: &RangeInclusive<i64>| {
            lasts.end() * MINUTE_MS >= shortest && lasts.start() * MINUTE_MS <= longest
        };
        if !reading.lasts.iter().all(is_close) {
            // The title says that it lasts longer or less long than the book.
            self.doubt("other_duration");
        }
    }

    fn read_size(&mut self, duration_ms: i64, reading: &Reading, release: &Release) {
        if release.seeders == Some(0) {
            self.refuse("no_seeders");
        }
        if release.size <= 0 {
            return self.doubt("size_unknown");
        }
        let is_known = duration_ms > 0;
        let bitrate = bitrate(release, if is_known { duration_ms } else { SHORTEST_MS });
        if bitrate < LEAST {
            return self.refuse("too_small");
        }
        if !is_known {
            if !reading.is_audio {
                self.doubt("maybe_not_audio");
            }
            return;
        }
        if reading.is_pack {
            return;
        }
        if bitrate > MOST {
            self.doubt("too_big");
        }
        if let Some(said) = reading.kbps.map(i64::from) {
            if bitrate.saturating_mul(DIFFERENCE) < said {
                self.doubt("smaller_than_said");
            } else if bitrate > said * DIFFERENCE {
                self.doubt("bigger_than_said");
            }
        }
    }

    /// What makes one better than another, in this order.
    fn describe(&mut self, duration_ms: i64, reading: &Reading, release: &Release) {
        let mut note = |is_so: bool, reason| {
            if is_so {
                self.reasons.push(reason);
            }
            is_so
        };
        let is_measured = duration_ms > 0 && release.size > 0 && !reading.is_pack;
        let bitrate = bitrate(release, duration_ms);
        let quality = if !is_measured {
            2
        } else if note(GOOD.contains(&bitrate), "good_quality") {
            0
        } else if note(bitrate > *GOOD.end(), "heavy") {
            1
        } else {
            note(true, "low_quality");
            3
        };
        let is_shared = note(release.seeders >= Some(MANY_SEEDERS), "many_seeders");
        let is_m4b = note(reading.senses.contains(&Sense::M4b), "m4b");
        let has_narrator = note(reading.narrator == Some(true), "wanted_narrator");
        let has_other = note(reading.narrator == Some(false), "other_narrator");
        let is_free = note(release.freeleech, "freeleech");
        // One that says nothing may still be in another language.
        let says_language = !reading.languages.is_empty() || !reading.speaks.is_empty();
        self.taste = [
            u8::from(!says_language),
            quality,
            u8::from(!is_shared),
            u8::from(!is_m4b),
            u8::from(!has_narrator) + u8::from(has_other),
            u8::from(!is_free),
        ];
    }
}

/// In kbit/s, which are bits in a millisecond.
fn bitrate(release: &Release, duration_ms: i64) -> i64 {
    release.size.saturating_mul(8) / duration_ms.max(1)
}
