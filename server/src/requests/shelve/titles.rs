//! Whether a text names the book that was asked for.
//!
//! No rule tells which words make another book: "Fondation et Empire" is not "Fondation", and "(1
//! of 5)" is not "(2 of 5)". So what is known of the book is taken out of the text, once, and the
//! text names the book only if its title was there and nothing remains. With one word too much,
//! something else has to say that it is the book, and with a number too much only a person can.

use std::{cmp::Reverse, collections::HashSet};

use crate::{
    metadata::Metadata,
    scan::names::{PARTS, VOLUMES},
    text::key,
};

/// Words that say nothing of which book it is.
const NOTES: [&str; 22] = [
    "unabridged",
    "texte",
    "integral",
    "livre",
    "audio",
    "audiobook",
    "book",
    "mp3",
    "m4b",
    "de",
    "par",
    "by",
    "lu",
    "read",
    "narrated",
    "tome",
    "volume",
    "vol",
    "episode",
    "t",
    "various",
    "artists",
];
/// Some volumes are counted in words. Most of them also say "tome" or "book".
const NUMBERS: [&str; 17] = [
    "deux", "trois", "quatre", "cinq", "six", "sept", "huit", "neuf", "dix", "two", "three",
    "four", "five", "seven", "eight", "nine", "ten",
];
/// What programs write instead of an author.
const NOBODY: [&str; 6] =
    ["various", "various artists", "audible", "audiobook", "audiobooks", "livre audio"];
/// Longer than any title with all its notes.
const MAX_WORDS: usize = 60;
/// Of people, or of series. Nobody writes more of them in a title.
const MAX_NAMES: usize = 5;

type Phrase = Vec<String>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Says {
    ThisBook,
    /// No title at all: a name of a person, or a note.
    Nothing,
    /// The whole title and other words, but no number, no volume and no part.
    TitleAndMore,
    /// The title with a number that is not known, a part of it, or only the series.
    Doubt,
    AnotherBook,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Title,
    Series,
    /// Of the volume in the series.
    Number,
    Other,
}

/// What a text may say of the book.
pub struct Known {
    asin: String,
    title: Phrase,
    /// The longest first: the name of a series often holds the title of its first book.
    phrases: Vec<(Kind, Phrase)>,
    authors: Vec<Phrase>,
    /// Those who may be named where the author is expected.
    others: Vec<Phrase>,
}

impl Known {
    pub fn new(book: &Metadata) -> Self {
        let names = |names: &[String]| -> Vec<Phrase> {
            names.iter().take(MAX_NAMES).map(|name| words(name)).collect()
        };
        let authors = names(&book.authors);
        let mut others = names(&book.narrators);
        others.extend(names(std::slice::from_ref(&book.publisher)));

        let mut phrases = vec![(Kind::Title, words(&book.title))];
        for volume in book.series.iter().take(MAX_NAMES) {
            phrases.push((Kind::Series, words(&volume.name)));
            phrases.push((Kind::Number, words(&volume.number)));
        }
        let year = book.year.map(|year| words(&year.to_string()));
        let mut more = vec![words(&book.subtitle), year.unwrap_or_default()];
        // Not a volume, as "livre" and "book" are alone.
        more.extend(["livre audio", "audio book"].map(words));
        more.extend(others.iter().cloned());
        for author in &authors {
            // "Durand, Zoé" and "Durand" are "Zoé Durand".
            let mut turned = author.clone();
            turned.rotate_right(author.len().min(1));
            more.extend([author.clone(), turned.iter().take(1).cloned().collect(), turned]);
        }
        phrases.extend(more.into_iter().map(|phrase| (Kind::Other, phrase)));
        phrases.retain(|(_, phrase)| !phrase.is_empty());
        phrases.sort_by_key(|(_, phrase)| Reverse(phrase.len()));

        let asin = book.asin.as_deref().unwrap_or_default().trim().to_lowercase();
        Self { asin, title: words(&book.title), phrases, authors, others }
    }

    pub fn is_asin(&self, asin: &str) -> bool {
        !self.asin.is_empty() && asin.trim().to_lowercase() == self.asin
    }

    pub fn says(&self, text: &str) -> Says {
        let mut left = words(text);
        if left.iter().any(|word| self.is_asin(word)) {
            return Says::ThisBook;
        }
        if left.len() > MAX_WORDS {
            return Says::Doubt;
        }
        let (mut has_title, mut has_series) = (false, false);
        for (kind, phrase) in &self.phrases {
            let found = left.windows(phrase.len()).position(|words| words == phrase);
            let Some(at) = found else { continue };
            let is_volume = *kind == Kind::Number && at > 0 && is_one_of(&VOLUMES, &left[at - 1]);
            // The words on both sides do not become one phrase.
            left[at - usize::from(is_volume)..at + phrase.len()].fill(String::new());
            has_title |= *kind == Kind::Title;
            has_series |= matches!(kind, Kind::Series | Kind::Number);
        }
        left.retain(|word| !word.is_empty());
        let is_known = left.iter().all(|word| is_one_of(&NOTES, word));
        let is_shorter =
            left.iter().all(|word| is_one_of(&NOTES, word) || self.title.contains(word));
        match (has_title, has_series) {
            (true, _) if is_known => Says::ThisBook,
            (true, _) if !left.iter().any(|word| counts(word)) => Says::TitleAndMore,
            (false, false) if is_known => Says::Nothing,
            (false, _) if !is_shorter => Says::AnotherBook,
            _ => Says::Doubt,
        }
    }

    /// Whether these people are none of those of the book. The narrator is often where the author
    /// is expected.
    pub fn are_others(&self, people: &[String]) -> bool {
        // Whoever comes after many others is not the author.
        let mut people = people.iter().take(4 * MAX_NAMES).map(|name| words(name)).peekable();
        let is_known = |name: Phrase| {
            NOBODY.contains(&name.join(" ").as_str())
                || self.authors.iter().chain(&self.others).any(|known| is_same_person(known, &name))
        };
        !self.authors.is_empty() && people.peek().is_some() && !people.any(is_known)
    }
}

fn is_one_of(words: &[&str], word: &str) -> bool {
    words.contains(&word)
}

/// Whether a word may say which volume or which part it is: "2", "II", "Book", "partie".
fn counts(word: &str) -> bool {
    let is_roman = word.chars().all(|c| "ivx".contains(c));
    let is_number = word.contains(char::is_numeric) || is_roman || is_one_of(&NUMBERS, word);
    is_one_of(&VOLUMES, word) || is_one_of(&PARTS, word) || is_number && !is_one_of(&NOTES, word)
}

/// Without the zeros of "02", and "T02" is "tome 2".
fn words(text: &str) -> Phrase {
    let is_number = |word: &str| !word.is_empty() && word.bytes().all(|b| b.is_ascii_digit());
    let mut words = Vec::new();
    for word in key(text).split(' ').filter(|word| !word.is_empty()) {
        let volume = word.strip_prefix('t').filter(|number| is_number(number));
        words.extend(volume.map(|_| "t".to_owned()));
        let word = volume.unwrap_or(word);
        let short = if is_number(word) { word.trim_start_matches('0') } else { word };
        words.push(if short.is_empty() { word } else { short }.to_owned());
    }
    words
}

/// "J. K. Rowling", "Rowling, J.K." and "Rowling" are the same one, but not two people who only
/// share a name.
fn is_same_person(a: &Phrase, b: &Phrase) -> bool {
    let long = |name: &Phrase| -> HashSet<String> {
        name.iter().filter(|word| word.chars().count() > 1).cloned().collect()
    };
    let (long_a, long_b) = (long(a), long(b));
    if long_a.is_empty() || long_b.is_empty() {
        return a == b;
    }
    long_a.is_subset(&long_b) || long_b.is_subset(&long_a)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metadata::Volume;

    fn book(title: &str, series: &str, number: &str) -> Metadata {
        Metadata {
            title: title.to_owned(),
            authors: vec!["Zoé Durand".to_owned()],
            narrators: vec!["Anne Petit".to_owned()],
            publisher: "Le Grand Large".to_owned(),
            year: Some(2019),
            asin: Some("B0TEST0001".to_owned()),
            series: vec![Volume { name: series.to_owned(), number: number.to_owned() }],
            ..Metadata::default()
        }
    }

    #[test]
    fn what_a_text_says() {
        let book =
            Metadata { subtitle: "Un hiver".to_owned(), ..book("Le Phare", "Les Marées", "1") };
        let known = Known::new(&book);
        for (says, texts) in [
            (
                Says::ThisBook,
                &[
                    "Le Phare",
                    "LE_PHARE",
                    "Le Phare (Unabridged)",
                    "Le Phare : Un hiver",
                    "Zoé Durand - Le Phare",
                    "Durand, Zoé - Le Phare (Texte intégral)",
                    "Les Marées, Tome 1 - Le Phare",
                    "Les Marées 01 - Le Phare",
                    "Les Marées T01 - Le Phare",
                    "Le Phare: Les Marées, Book 1",
                    "Le Phare lu par Anne Petit (2019) [MP3]",
                    "Something else [B0TEST0001]",
                ][..],
            ),
            (
                Says::Nothing,
                &["", " ", "Zoé Durand", "Audiobook", "Durand - Le Grand Large", "2019"],
            ),
            (
                Says::TitleAndMore,
                &[
                    "Le Phare [French]",
                    "Le Phare et la Mer",
                    "Le Phare Le Phare",
                    "Le Phare - Intégrale",
                    "Le Phare lu par Luc Martin [MP3]",
                    "Le Phare (Livre audio) [French]",
                    "Les Marées, Tome 1 - Le Phare [French]",
                    "[French] Le Phare T01 (2019)",
                ],
            ),
            (
                Says::Doubt,
                &[
                    "Phare",
                    "Les Marées",
                    "Les Marées, Tome 1",
                    "Tome 1",
                    "Les Marées, Tome 2 - Le Phare [French]",
                    "Le Phare [French] 2",
                    "Le Phare, Tome 1 et 2",
                    "Le Phare, Book Two",
                    "Le Phare, second tome",
                    "Le Phare, dernière partie",
                    "Le Phare Deux",
                    "Le Phare X",
                    "Les Marées, Tome 2 - Le Phare",
                    "Le Phare 2",
                    "Le Phare (1/2)",
                    "Le Phare II",
                    "Le Phare [B0TEST0002]",
                    "Le Phare 2020",
                    "Le Phare 1 1",
                ],
            ),
            (
                Says::AnotherBook,
                &["La Pluie", "Les Marées, Tome 2", "Le Grand Phare", "Tome 2", "French"],
            ),
        ] {
            for text in texts {
                assert_eq!(known.says(text), says, "{text}");
            }
        }
        // A number of the volume in two pieces is not two numbers.
        let known = Known::new(&self::book("Le Phare", "Les Marées", "2.5"));
        assert_eq!(known.says("Les Marées 2.5 - Le Phare"), Says::ThisBook);
        assert_eq!(known.says("Le Phare 5"), Says::Doubt);
    }

    #[test]
    fn two_volumes_are_two_books() {
        for (one, two) in [
            ("Le Phare (Tome I)", "Le Phare (Tome II)"),
            ("Le Phare (Partie 1)", "Le Phare (Partie 2)"),
            ("Le Phare (1/2)", "Le Phare (2/2)"),
            ("Le Phare (1 of 5)", "Le Phare (2 of 5)"),
            ("Le Phare", "L'Enfant du Phare"),
            ("Le Phare", "Le Phare et la Mer"),
            ("Le Phare", "Le Phare 2"),
            ("Le Phare 1", "Le Phare 11"),
        ] {
            for series in ["Le Phare", "Le Cycle du Phare", "Les Marées"] {
                let books = [book(one, series, "1"), book(two, series, "2")];
                let [first, second] = books.each_ref().map(Known::new);
                for form in ["{}", "Zoé Durand - {}", "{} (Unabridged)"] {
                    let [one, two] = [one, two].map(|title| form.replace("{}", title));
                    assert_eq!(first.says(&one), Says::ThisBook, "{one}");
                    assert_eq!(second.says(&two), Says::ThisBook, "{two}");
                    let others = [Says::TitleAndMore, Says::Doubt, Says::AnotherBook];
                    assert!(others.contains(&first.says(&two)), "{one}: {two}");
                    assert!(others.contains(&second.says(&one)), "{two}: {one}");
                }
            }
        }
    }

    #[test]
    fn the_first_book_often_gives_its_name_to_the_series() {
        for series in ["Le Phare", "Le Cycle du Phare", "Le Phare et la Mer"] {
            let known = Known::new(&book("Le Phare", series, "1"));
            for text in ["Le Phare: {}, tome 1", "{} 1 - Le Phare", "Le Phare"] {
                assert_eq!(known.says(&text.replace("{}", series)), Says::ThisBook, "{series}");
            }
            let known = Known::new(&book("La Pluie", series, "2"));
            for text in ["Le Phare: {}, tome 1", "{} 1 - Le Phare", "Le Phare"] {
                assert_ne!(known.says(&text.replace("{}", series)), Says::ThisBook, "{series}");
            }
        }
    }

    #[test]
    fn a_title_takes_no_time_whatever_is_in_it() {
        let name = |length: usize| "a ".repeat(length);
        let volume = |length| Volume { name: name(length), number: name(length + 5) };
        let book = Metadata {
            title: "a".to_owned(),
            subtitle: name(2),
            authors: (3..100).map(name).collect(),
            narrators: (8..100).map(name).collect(),
            series: (13..100).map(volume).collect(),
            ..Metadata::default()
        };
        let known = Known::new(&book);
        assert!(known.phrases.len() < 50 && known.authors.len() == MAX_NAMES);
        let start = std::time::Instant::now();
        for length in (0..=MAX_WORDS).chain([100_000]) {
            assert_ne!(known.says(&(name(length) + "b")), Says::ThisBook);
        }
        assert!(known.are_others(&vec!["Luc Martin ".repeat(100); 10_000]));
        assert!(start.elapsed().as_secs() < 2, "{:?}", start.elapsed());
    }

    #[test]
    fn people() {
        let known = Known::new(&book("Le Phare", "", ""));
        let are_others = |names: &[&str]| {
            known.are_others(&names.iter().map(|name| (*name).to_owned()).collect::<Vec<_>>())
        };
        for same in [
            &["Zoé Durand"][..],
            &["DURAND Zoe"],
            &["Durand"],
            &["Z. Durand"],
            &["Zoé M. Durand"],
            &["Somebody Else", "Zoé Durand"],
            &["Anne Petit"],
            &["Le Grand Large"],
            &["Various Artists"],
            &[],
        ] {
            assert!(!are_others(same), "{same:?}");
        }
        assert!(are_others(&["Luc Martin"]) && are_others(&["Anne Durand"]));
        assert!(!Known::new(&Metadata::default()).are_others(&["Luc Martin".to_owned()]));
    }
}
