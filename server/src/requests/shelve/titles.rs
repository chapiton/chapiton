//! What a text says of the book that was asked for.
//!
//! No rule tells which words make another book: "Fondation et Empire" is not "Fondation", and "(1
//! of 5)" is not "(2 of 5)". So what is known of the book is taken out of the text, once, and the
//! text names the book only if its title was there and nothing remains. What remains beside the
//! title makes a longer one, which is another book. Behind a mark, as in "Fondation [French]", it
//! may be a note.

use std::{cmp::Reverse, collections::HashSet};

use crate::{
    metadata::Metadata,
    scan::names::{PARTS, VOLUMES},
    text::{fold, key},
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
/// What ends a name. A sign that is not here joins two words: "Dune & Co" is one name.
const MARKS: [char; 24] = [
    ',', ';', ':', '!', '?', '(', ')', '[', ']', '{', '}', '<', '>', '/', '\\', '|', '"', '«', '»',
    '“', '”', '–', '—', '*',
];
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
    /// The start of the title, or other words behind a mark. It does not say another book.
    LessOrMore,
    /// Another number, volume or part, only the series, or a longer title.
    Doubt,
    /// The series with the number of another volume, and not the title.
    AnotherVolume,
    /// Or the right one with the number of another volume: publishers count them in their own way.
    AnotherTitle,
    AnotherAuthor,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Kind {
    Title,
    /// "The Salt Road" in "The Salt Road: A Novel". Few tags say more.
    Start,
    Series,
    /// Of the volume in the series.
    Number,
    Other,
}

/// What a text may say of the book.
pub struct Known {
    asin: String,
    /// The series where the number of the book is known.
    series: Vec<Phrase>,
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

        let start = book.title.split([':', '(', '[']).next().unwrap_or_default();
        let mut phrases = vec![(Kind::Title, words(&book.title)), (Kind::Start, words(start))];
        phrases.dedup_by(|start, title| start.1 == title.1);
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
        let numbered = book.series.iter().filter(|volume| !volume.number.is_empty());
        let series = numbered.take(MAX_NAMES).map(|volume| words(&volume.name)).collect();
        Self { asin, series, phrases, authors, others }
    }

    pub fn is_asin(&self, asin: &str) -> bool {
        !self.asin.is_empty() && asin.trim().to_lowercase() == self.asin
    }

    pub fn says(&self, text: &str) -> Says {
        let names = names(text);
        let mut left = names.concat();
        if left.iter().any(|word| self.is_asin(word)) {
            return Says::ThisBook;
        }
        if left.len() > MAX_WORDS {
            return Says::Doubt;
        }
        let is_in_series = self.series.iter().any(|name| place(&left, name).is_some());
        let mut found = HashSet::new();
        for (kind, phrase) in &self.phrases {
            let Some(at) = place(&left, phrase) else { continue };
            let is_volume = *kind == Kind::Number && at > 0 && is_one_of(&VOLUMES, &left[at - 1]);
            // The words on both sides do not become one phrase.
            left[at - usize::from(is_volume)..at + phrase.len()].fill(String::new());
            found.insert(*kind);
        }
        let is_longer = self.is_in_longer_name(&names, &left);
        let is_volume = |pair: &[String]| is_one_of(&VOLUMES, &pair[0]) && is_number(&pair[1]);
        let has_other_number = !found.contains(&Kind::Number) && left.windows(2).any(is_volume);
        left.retain(|word| !word.is_empty());
        let is_known = left.iter().all(|word| is_one_of(&NOTES, word));
        let is_counted = left.iter().any(|word| counts(word));
        let has_words = left.iter().any(|word| !is_one_of(&NOTES, word) && !counts(word));
        let [has_title, has_start, has_series, has_number] =
            [Kind::Title, Kind::Start, Kind::Series, Kind::Number]
                .map(|kind| found.contains(&kind));
        if is_in_series && has_other_number {
            if has_title || has_start { Says::AnotherTitle } else { Says::AnotherVolume }
        } else if has_title && is_known {
            Says::ThisBook
        } else if has_title || has_start {
            // "Saga: The Sea" is not "Saga: The Wind", which starts the same.
            let has_other_end = !has_title && left.iter().any(|word| self.is_foreign(word));
            if is_counted || has_other_end || is_longer { Says::Doubt } else { Says::LessOrMore }
        } else if has_words {
            Says::AnotherTitle
        } else if is_known && !has_series && !has_number {
            Says::Nothing
        } else {
            Says::Doubt
        }
    }

    /// Whether what is left has words of a name that holds the title. The title may also be alone in
    /// another name: "Dune: Children of Dune".
    fn is_in_longer_name(&self, names: &[Phrase], left: &[String]) -> bool {
        let all = names.concat();
        let is_left = |word: &String| !word.is_empty() && !is_one_of(&NOTES, word);
        let titles = self.phrases.iter().filter(|(kind, _)| *kind == Kind::Title);
        titles.flat_map(|(_, title)| places(&all, title)).any(|(from, to)| {
            let mut end = 0;
            names.iter().any(|name| {
                let start = end;
                end += name.len();
                let is_beside = start < to && from < end;
                is_beside && (start..end).any(|at| !(from..to).contains(&at) && is_left(&left[at]))
            })
        })
    }

    /// Whether this word is not in the title.
    fn is_foreign(&self, word: &String) -> bool {
        let is_in_title =
            |(kind, phrase): &(Kind, Phrase)| *kind == Kind::Title && phrase.contains(word);
        !is_one_of(&NOTES, word) && !self.phrases.iter().any(is_in_title)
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

fn place(words: &[String], phrase: &[String]) -> Option<usize> {
    places(words, phrase).next().map(|(start, _)| start)
}

/// Where this phrase starts and ends, each time that it is there.
fn places(words: &[String], phrase: &[String]) -> impl Iterator<Item = (usize, usize)> {
    let length = phrase.len();
    let places = words.windows(length.max(1)).enumerate();
    places.filter(move |(_, words)| *words == phrase).map(move |(at, _)| (at, at + length))
}

fn is_number(word: &str) -> bool {
    !word.is_empty() && word.bytes().all(|byte| byte.is_ascii_digit())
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

/// The words of each name in a text: a mark ends a name, or a dash with a space beside it.
fn names(text: &str) -> Vec<Phrase> {
    if !text.contains(char::is_alphanumeric) {
        return vec![words(text)];
    }
    let text = fold(text).replace(['_', '.'], " ");
    let parts = text.split(MARKS).flat_map(|part| part.split(" -"));
    parts.flat_map(|part| part.split("- ")).map(words).collect()
}

/// Without the zeros of "02", and "T02" is "tome 2".
fn words(text: &str) -> Phrase {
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
                Says::LessOrMore,
                &[
                    "Le Phare [French]",
                    "Le Phare - Le Phare",
                    "Le Phare - Intégrale",
                    "Le Phare_-_lu par Luc Martin [MP3]",
                    "Le Phare- lu par Luc Martin",
                    "Le Phare -lu par Luc Martin",
                    "Le Phare audiobook [French]",
                    "Le Phare, lu par Luc Martin",
                    "Le Phare - 2019 - Luc Martin",
                    "Le Phare (Livre audio) [French]",
                    "Les Marées, Tome 1 - Le Phare [French]",
                    "[French] Le Phare T01 (2019)",
                ],
            ),
            (
                Says::Doubt,
                &[
                    "Les Marées",
                    "Les Marées 2",
                    "Les Marées (2021)",
                    "Les Marées 1, 2",
                    "Les Marées, Tome 1 / Tome 2",
                    "Tome 2",
                    "Les Marées, Tome 1",
                    "Tome 1",
                    "Le Phare [French] 2",
                    "Le Phare, Tome 1 et 2",
                    "Le Phare, Book Two",
                    "Le Phare, second tome",
                    "Le Phare, dernière partie",
                    "Le Phare Deux",
                    "Le Phare X",
                    "Le Phare 2",
                    "Le Phare (1/2)",
                    "Le Phare II",
                    "Le Phare [B0TEST0002]",
                    "Le Phare 2020",
                    "Le Phare 1 1",
                    "Le Phare Le Phare",
                ],
            ),
            (
                Says::AnotherVolume,
                &[
                    "Les Marées, Tome 2",
                    "Les Marées T02 - La Pluie",
                    "La Pluie (Les Marées, Book 2)",
                ],
            ),
            (
                Says::AnotherTitle,
                &[
                    "Phare",
                    "La Pluie",
                    "Le Grand Phare",
                    "French",
                    "Les Marées, tome 1 - La Pluie",
                    "Les Marées, Tome 2 - Le Phare [French]",
                ],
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
        assert_eq!(known.says("Les Marées, tome 2"), Says::AnotherVolume);
        // Nobody knows its number.
        let known = Known::new(&self::book("Le Phare", "Les Marées", ""));
        assert_eq!(known.says("Les Marées, tome 2 - La Pluie"), Says::AnotherTitle);
        assert_eq!(known.says("Les Marées, tome 2 - Le Phare"), Says::Doubt);
    }

    #[test]
    fn the_start_of_a_title() {
        for title in ["Le Phare: Un hiver", "Le Phare : tome 1", "Le Phare (roman)", "Le Phare [2]"]
        {
            let known = Known::new(&book(title, "Les Marées", "1"));
            assert_eq!(known.says(title), Says::ThisBook);
            for text in ["Le Phare", "Le Phare (Unabridged)", "Les Marées, tome 1: Le Phare"] {
                assert_eq!(known.says(text), Says::LessOrMore, "{title}: {text}");
            }
            assert_eq!(known.says("Le Phare 3"), Says::Doubt);
            assert_eq!(known.says("Les Marées, tome 2: Le Phare"), Says::AnotherTitle);
            assert_eq!(known.says("Phare"), Says::AnotherTitle);
        }
        // The start may only be the name of a saga, and its volumes are as long as each other.
        let known = Known::new(&book("Les Marées : Le Phare", "Les Marées", "1"));
        for (text, says) in [
            ("Les Marées - Tome 1 - Le Phare", Says::LessOrMore),
            ("Les Marées : La Pluie", Says::Doubt),
            ("Les Marées : Le Phare [French]", Says::LessOrMore),
        ] {
            assert_eq!(known.says(text), says, "{text}");
        }
        for title in ["(Le Phare)", ": Le Phare", ":"] {
            let known = Known::new(&book(title, "", ""));
            assert_ne!(known.says("La Pluie"), Says::LessOrMore, "{title}");
        }
    }

    /// The words behind a mark are about the book, the others are in its title.
    #[test]
    fn a_longer_title_is_another_one() {
        for (title, texts) in [
            (
                "Le Phare",
                &[
                    "Le Phare et la Mer",
                    "L'Enfant du Phare / Le Phare et la Mer",
                    "Le Phare & Cie",
                    "Le Phare\u{a0}bleu",
                    "Sous Le.Phare",
                    "Le Phare-Vert",
                    "Le Phare : la fille de Le Phare",
                    "Zoé Durand - Le Phare Anne Petit bleu",
                    "Les Marées, tome 1 - Le Phare et la Mer (Unabridged)",
                    // Nobody can tell a reader that the shop does not name from a title.
                    "Le Phare lu par Luc Martin",
                ][..],
            ),
            ("Fondation", &["Fondation et Empire", "Fondation - Fondation et Empire"]),
            ("Foundation", &["Second Foundation"]),
            ("Dune", &["Le Messie de Dune", "Children of Dune", "Dune : Le Messie de Dune"]),
            ("Le Horla", &["Le Horla et autres contes"]),
            ("Dracula", &["Dracula's Guest", "Dracula’s Guest"]),
            ("Les Marées : Le Phare", &["Les Marées : Le Phare et la Mer"]),
        ] {
            for series in ["", title, "Les Marées"] {
                let known = Known::new(&book(title, series, "1"));
                for text in texts {
                    assert_eq!(known.says(text), Says::Doubt, "{title}, {series}: {text}");
                }
            }
        }
        // What the book explains is not another word, wherever it is.
        let known = Known::new(&book("Le Phare", "Le Cycle du Phare", "1"));
        for text in [
            "Zoé Durand Le Phare 2019 Le Grand Large lu par Anne Petit",
            "Le Cycle du Phare 1 Le Phare",
        ] {
            assert_eq!(known.says(text), Says::ThisBook, "{text}");
        }
        for sign in ["?", "***"] {
            let known = Known::new(&book(sign, "", ""));
            assert_eq!(known.says(sign), Says::ThisBook, "{sign}");
        }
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
                    assert_ne!(first.says(&two), Says::ThisBook, "{one}: {two}");
                    assert_ne!(second.says(&one), Says::ThisBook, "{two}: {one}");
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
