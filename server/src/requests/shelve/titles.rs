//! Whether a text names the book that was asked for.
//!
//! No rule tells which words make another book: "Fondation et Empire" is not "Fondation", and "(1
//! of 5)" is not "(2 of 5)". So a text names the book only if nothing remains of it without the
//! title and what is known of the book. One word too much, and it is another one.

use std::collections::HashSet;

use crate::{metadata::Metadata, text::key};

/// They say nothing of which book it is.
const NOTES: [&str; 14] = [
    "unabridged",
    "texte integral",
    "integral",
    "livre audio",
    "audiobook",
    "audio book",
    "mp3",
    "m4b",
    "de",
    "par",
    "by",
    "lu par",
    "read by",
    "narrated by",
];
const VOLUMES: [&str; 7] = ["", "tome", "volume", "vol", "book", "livre", "episode"];
/// What programs write instead of an author.
const NOBODY: [&str; 6] =
    ["various", "various artists", "audible", "audiobook", "audiobooks", "livre audio"];
/// Longer than any title with all its notes.
const MAX_WORDS: usize = 60;
/// Of each kind. Nobody writes more of them in a title.
const MAX_NAMES: usize = 5;

type Phrase = Vec<String>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Says {
    ThisBook,
    /// No title at all: a name of a person, or a note.
    Nothing,
    AnotherBook,
}

/// What a text may say of the book.
pub struct Known {
    asin: String,
    /// The title first, then the notes and the people, then the series.
    phrases: Vec<Phrase>,
    /// Where the series start.
    series: usize,
    authors: Vec<Phrase>,
    /// Those who may be named where the author is expected.
    others: Vec<Phrase>,
}

impl Known {
    pub fn new(book: &Metadata) -> Self {
        let names = |names: &[String]| -> Vec<Phrase> {
            names.iter().map(|name| words(name)).filter(|name| !name.is_empty()).collect()
        };
        let authors = names(&book.authors);
        let mut others = names(&book.narrators);
        others.extend(names(std::slice::from_ref(&book.publisher)));

        let mut phrases: Vec<Phrase> = vec![words(&book.title)];
        phrases.extend(NOTES.map(words));
        phrases.push(words(&book.subtitle));
        phrases.extend(book.year.map(|year| words(&year.to_string())));
        phrases.extend(others.iter().take(MAX_NAMES).cloned());
        for author in authors.iter().take(MAX_NAMES) {
            // "Durand, Zoé" and "Durand" are "Zoé Durand".
            let mut turned = author.clone();
            turned.rotate_right(1);
            phrases.extend([turned[..1].to_vec(), turned, author.clone()]);
        }
        let series = phrases.len();
        for volume in book.series.iter().take(MAX_NAMES) {
            phrases.push(words(&volume.name));
            let number = words(&volume.number);
            if number.is_empty() {
                continue;
            }
            phrases.push(vec![format!("t{}", number.concat())]);
            phrases.extend(VOLUMES.map(|word| [words(word), number.clone()].concat()));
        }
        let asin = book.asin.as_deref().unwrap_or_default().trim().to_lowercase();
        Self { asin, phrases, series, authors, others }
    }

    pub fn is_asin(&self, asin: &str) -> bool {
        !self.asin.is_empty() && asin.trim().to_lowercase() == self.asin
    }

    pub fn says(&self, text: &str) -> Says {
        let words = words(text);
        if words.is_empty() {
            Says::Nothing
        } else if words.iter().any(|word| self.is_asin(word))
            || words.len() <= MAX_WORDS && are_made_of(&words, &self.phrases, 0)
        {
            Says::ThisBook
        } else if are_made_of(&words, &self.phrases[..self.series], 1) {
            Says::Nothing
        } else {
            Says::AnotherBook
        }
    }

    /// Whether these people are none of those of the book. The narrator is often where the author
    /// is expected.
    pub fn are_others(&self, people: &[String]) -> bool {
        let people: Vec<_> = people.iter().map(|name| words(name)).collect();
        let is_known = |name: &Phrase| {
            NOBODY.contains(&name.join(" ").as_str())
                || self.authors.iter().chain(&self.others).any(|known| is_same_person(known, name))
        };
        !self.authors.is_empty() && !people.is_empty() && !people.iter().any(is_known)
    }
}

/// Without the zeros of "02".
fn words(text: &str) -> Phrase {
    let is_number = |word: &str| word.bytes().all(|byte| byte.is_ascii_digit());
    let clean = |word: &str| match word.trim_start_matches('0') {
        short if is_number(word) && !short.is_empty() => short.to_owned(),
        _ => word.to_owned(),
    };
    key(text).split(' ').filter(|word| !word.is_empty()).map(clean).collect()
}

/// Whether the words are some of these phrases one after the other, each one once at most. `used`
/// has one bit for each phrase, and the first one must be used in the end.
fn are_made_of(words: &[String], phrases: &[Phrase], used: u128) -> bool {
    if words.is_empty() {
        return used & 1 == 1;
    }
    let is_free = |index: usize| used & 1 << index == 0;
    phrases.iter().take(128).enumerate().any(|(index, phrase)| {
        // A series often has the name of its first book. Which of the two comes first says nothing,
        // and trying both each time would take forever.
        let is_first = || !(0..index).any(|other| is_free(other) && phrases[other] == *phrase);
        is_free(index)
            && !phrase.is_empty()
            && words.starts_with(phrase)
            && is_first()
            && are_made_of(&words[phrase.len()..], phrases, used | 1 << index)
    })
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
                Says::AnotherBook,
                &[
                    "Phare",
                    "Les Marées",
                    "Les Marées, Tome 1",
                    "Les Marées, Tome 2 - Le Phare",
                    "Le Phare 2",
                    "Le Phare (1/2)",
                    "Le Phare et la Mer",
                    "Le Phare Le Phare",
                    "Le Phare - Intégrale",
                    "Le Phare [B0TEST0002]",
                    "Le Phare 2020",
                ],
            ),
        ] {
            for text in texts {
                assert_eq!(known.says(text), says, "{text}");
            }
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
            let books = [book(one, "Le Phare", "1"), book(two, "Le Phare", "2")];
            let [first, second] = books.each_ref().map(Known::new);
            for form in ["{}", "Zoé Durand - {}", "{} (Unabridged)"] {
                let [one, two] = [one, two].map(|title| form.replace("{}", title));
                assert_eq!(first.says(&one), Says::ThisBook, "{one}");
                assert_eq!(second.says(&two), Says::ThisBook, "{two}");
                assert_eq!(first.says(&two), Says::AnotherBook, "{one}: {two}");
                assert_eq!(second.says(&one), Says::AnotherBook, "{two}: {one}");
            }
        }
        // The first book often gives its name to the series.
        let first = Known::new(&book("Le Phare", "Le Phare", "1"));
        assert_eq!(first.says("Le Phare: Le Phare, tome 1"), Says::ThisBook);
        assert_eq!(first.says("Le Phare, tome 1"), Says::ThisBook);
    }

    #[test]
    fn a_crafted_name_does_not_take_forever() {
        let volume = Volume { name: "a".to_owned(), number: "a".to_owned() };
        let book = Metadata {
            title: "a".to_owned(),
            authors: vec!["a".to_owned(), "a a".to_owned(), "a a a".to_owned()],
            narrators: vec!["a".to_owned(); 50],
            series: vec![volume; 50],
            ..Metadata::default()
        };
        assert_eq!(Known::new(&book).says(&"a ".repeat(59)), Says::AnotherBook);
        assert_eq!(Known::new(&book).says(&"a ".repeat(100_000)), Says::AnotherBook);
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
