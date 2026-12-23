//! What the names in a download say of the book that was asked for.

use std::collections::HashSet;

use crate::{
    requests::{
        Wanted,
        choose::{self, Book, Says},
    },
    scan::names::MAX_NAME,
    text::key,
};

/// What programs write instead of an author.
const NOBODY: [&str; 6] =
    ["various", "various artists", "audible", "audiobook", "audiobooks", "livre audio"];
/// After a number, these may be in a title: "13 chapitres".
const UNITS: [&str; 4] = ["chapters", "chapitres", "discs", "disques"];
/// Words, and signs between them. No title has so many of them with all its notes.
const MAX_PIECES: usize = 100;
/// Whoever comes after so many others is not the author.
const MAX_PEOPLE: usize = 20;

type Name = Vec<String>;

/// What a name may say of the book.
pub struct Known {
    book: Book,
    duration_ms: i64,
    title: String,
    year: String,
    asin: String,
    authors: Vec<Name>,
    /// Those who may be named where the author is expected.
    others: Vec<Name>,
}

impl Known {
    pub fn new(wanted: &Wanted) -> Self {
        let book = &wanted.metadata;
        let names =
            |names: &[String]| names.iter().take(MAX_PEOPLE).map(|name| words(name)).collect();
        let mut others: Vec<_> = names(&book.narrators);
        others.push(words(&book.publisher));
        Self {
            book: Book::new(wanted),
            duration_ms: wanted.duration_ms,
            title: key(&book.title),
            year: book.year.map(|year| year.to_string()).unwrap_or_default(),
            asin: book.asin.as_deref().unwrap_or_default().trim().to_lowercase(),
            authors: names(&book.authors),
            others,
        }
    }

    pub fn is_asin(&self, asin: &str) -> bool {
        !self.asin.is_empty() && asin.trim().to_lowercase() == self.asin
    }

    pub fn says(&self, name: &str) -> Says {
        // A tag may hold a whole book.
        let pieces = name.split(|c: char| !c.is_alphanumeric()).count();
        if name.len() > MAX_NAME || pieces > MAX_PIECES {
            return Says::Doubt;
        }
        if words(name).iter().any(|word| self.is_asin(word)) {
            return Says::ThisBook;
        }
        let says = choose::says(name, &self.book, self.duration_ms);
        // Whatever the title is made of, the same words are never those of another book.
        if key(name) == self.title {
            return says.min(Says::Less);
        }
        if says == Says::Nothing && self.may_be_a_title(name) { Says::Doubt } else { says }
    }

    /// "1984" and "13 chapitres" may be books. Beside a title, they say how a release was made.
    fn may_be_a_title(&self, name: &str) -> bool {
        let words = words(name);
        let mut next = words.iter().skip(1);
        words.iter().any(|word| {
            let has_unit = next.next().is_some_and(|unit| UNITS.contains(&unit.as_str()));
            let is_number = word.bytes().all(|byte| byte.is_ascii_digit());
            is_number && (has_unit || word.len() == 4 && *word != self.year)
        })
    }

    /// Whether these people are none of those of the book. The narrator is often where the author
    /// is expected.
    pub fn are_others(&self, people: &[String]) -> bool {
        let mut people = people.iter().take(MAX_PEOPLE).map(|name| words(name)).peekable();
        let is_known = |name: Name| {
            NOBODY.contains(&name.join(" ").as_str())
                || self.authors.iter().chain(&self.others).any(|known| is_same_person(known, &name))
        };
        !self.authors.is_empty() && people.peek().is_some() && !people.any(is_known)
    }
}

fn words(text: &str) -> Name {
    key(text).split(' ').map(str::to_owned).collect()
}

/// "J. K. Rowling", "Rowling, J.K." and "Rowling" are the same one, but not two people who only
/// share a name.
fn is_same_person(a: &Name, b: &Name) -> bool {
    let long = |name: &Name| -> HashSet<String> {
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
    use crate::metadata::{Metadata, Volume};

    fn book(title: &str, series: &str, number: &str) -> Wanted {
        let metadata = Metadata {
            title: title.to_owned(),
            authors: vec!["Zoé Durand".to_owned()],
            narrators: vec!["Anne Petit".to_owned()],
            publisher: "Le Grand Large".to_owned(),
            year: Some(2019),
            asin: Some("B0TEST0001".to_owned()),
            series: vec![Volume { name: series.to_owned(), number: number.to_owned() }],
            ..Metadata::default()
        };
        Wanted { metadata, duration_ms: (21 * 60 + 2) * 60 * 1000 }
    }

    #[test]
    fn what_a_name_says() {
        let known = Known::new(&book("Le Phare : Un hiver", "Les Marées", "1"));
        for (says, names) in [
            (
                Says::ThisBook,
                &[
                    "Le Phare : Un hiver",
                    "LE_PHARE_UN_HIVER",
                    "Zoé Durand - Le Phare - Un hiver (Texte intégral)",
                    "Les Marées T01 - Le Phare, Un hiver lu par Luc Martin (2019) [MP3]",
                    "Le Phare : Un hiver [French]",
                    "Something else [B0TEST0001]",
                ][..],
            ),
            (
                Says::Nothing,
                &["", " ", "Zoé Durand", "Audiobook", "Durand - Le Grand Large", "2019", "CD 2"],
            ),
            // It is for the duration to tell whether it is all of the book.
            (
                Says::Less,
                &[
                    "Le Phare",
                    "Les Marées, tome 1 : Le Phare (Unabridged)",
                    "Le Phare : Un hiver (CD 1)",
                    "Le Phare : Un hiver (Abridged)",
                ],
            ),
            (
                Says::Doubt,
                &[
                    "Le Phare : Un été",
                    "Le Phare : Un hiver et un été",
                    "Le Phare : Un hiver, partie 2",
                    "Le Phare : Un hiver - Luc Martin",
                    "Le Phare : Un hiver - Intégrale",
                    "Les Marées",
                    "Les Marées, tome 1",
                    "Tome 2",
                    "Partie 1",
                    // Any of them may be the title of another book.
                    "1984",
                    "Zoé Durand - 1984 (Unabridged)",
                    "61 Hours",
                    "11 Minutes",
                    "Zoé Durand - 13 chapitres",
                    "Autobiography",
                    "Roman",
                ],
            ),
            (
                Says::AnotherVolume,
                &["Les Marées 2", "Les Marées T02 - La Pluie", "La Pluie (Les Marées, Book 2)"],
            ),
            (
                Says::AnotherTitle,
                &[
                    "La Pluie",
                    "Les Marées, tome 1 - La Pluie",
                    "Les Marées, tome 2 - Le Phare : Un hiver",
                    "Le Phare 2",
                    "Sous le Phare : Un hiver et un été",
                    "Le Phare : Un hiver (Original Soundtrack)",
                ],
            ),
        ] {
            for name in names {
                assert_eq!(known.says(name), says, "{name}");
            }
        }
    }

    /// "61 Hours" says how long a book lasts, or is the title of another one.
    #[test]
    fn what_a_duration_says() {
        let same = ["Le Phare - 21 Hours", "Le Phare 21h02", "Le Phare [21:02:15]"];
        let other = ["Le Phare - 61 Hours", "Le Phare 11 h", "Le Phare - 11 Minutes"];
        let mut book = book("Le Phare", "", "");
        for says_duration in [Says::ThisBook, Says::Doubt] {
            let known = Known::new(&book);
            for name in same {
                assert_eq!(known.says(name), says_duration, "{name}");
            }
            for name in other.into_iter().chain(["61 Hours", "Zoé Durand - 12 h 30", "11 min"]) {
                assert_eq!(known.says(name), Says::Doubt, "{name}");
            }
            assert_eq!(known.says("Le Phare"), Says::ThisBook);
            // Now nobody knows how long it is.
            book.duration_ms = 0;
        }
        for duration_ms in [0, book.duration_ms, 1] {
            book.metadata.title = "61 Hours".to_owned();
            let known = Known::new(&Wanted { metadata: book.metadata.clone(), duration_ms });
            assert_eq!(known.says("Zoé Durand - 61 Hours"), Says::ThisBook);
        }
    }

    /// Without a title, a number that is missing says nothing.
    #[test]
    fn what_a_name_says_of_a_second_volume() {
        for (title, series) in
            [("Le Phare, tome 2", "Les Marées"), ("Le Phare", "Le Phare"), ("Tome 2", "Le Phare")]
        {
            let known = Known::new(&book(title, series, "2"));
            for name in ["", "Zoé Durand", "Audiobook", "CD 1", "2019", "21 h 02", "21:02:15"] {
                assert_eq!(known.says(name), Says::Nothing, "{title}, {series} <- {name}");
            }
            assert_eq!(known.says("Le Phare 2"), Says::ThisBook, "{title}, {series}");
            for name in ["Le Phare, tome 1", "Tome 1", "Roman"] {
                assert!(known.says(name) >= Says::Doubt, "{title}, {series} <- {name}");
            }
        }
        // It may be the first volume.
        assert_eq!(Known::new(&book("Le Phare, tome 2", "", "")).says("Le Phare"), Says::Doubt);
    }

    #[test]
    fn the_exact_title_is_never_the_one_of_another_book() {
        for title in [
            "Le Phare",
            "Le Phare (Tome II)",
            "Le Phare (1/2)",
            "Le Phare 11",
            "Tome 1",
            "1984",
            "Film",
            "?",
            "",
        ] {
            for series in ["", "Le Phare", "Le Cycle du Phare", "Les Marées"] {
                let known = Known::new(&book(title, series, "2"));
                assert!(known.says(title) <= Says::Less, "{title}, {series} 2");
                assert!(known.says("Le Phare Rouge") > Says::Less, "{title}, {series} 2");
            }
        }
    }

    #[test]
    fn a_name_takes_no_time_whatever_is_in_it() {
        let name = |length: usize| "a ".repeat(length);
        let volume = |length| Volume { name: name(length), number: name(length + 5) };
        let mut book = book("a", "", "");
        book.metadata.authors = (3..100).map(name).collect();
        book.metadata.series = (13..100).map(volume).collect();
        let known = Known::new(&book);
        let start = std::time::Instant::now();
        for piece in ["a ", "a&", "&", "1-", "de ", "a", "lu par "] {
            for length in [1, 30, 50, 100, 200, 100_000] {
                assert_ne!(known.says(&(piece.repeat(length) + "b")), Says::ThisBook, "{piece}");
            }
        }
        assert!(known.are_others(&vec!["Luc Martin ".repeat(100); 10_000]));
        assert!(start.elapsed().as_secs() < 5, "{:?}", start.elapsed());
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
        assert!(!Known::new(&Wanted::default()).are_others(&["Luc Martin".to_owned()]));
    }
}
