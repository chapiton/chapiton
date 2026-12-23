//! What names say: those of folders and files, and the ways to write a list of
//! people, a volume or a disc.

use crate::{
    metadata::{Metadata, Volume},
    text,
};

/// Longer than any real title or name.
pub const MAX_NAME: usize = 500;
/// Between the parts of a name: "Author - Title - 01".
pub const DASHES: [&str; 4] = [" - ", " – ", " — ", "--"];
/// What people do who did not write the book, as `text::key` gives it.
const ROLES: [&str; 25] = [
    "traducteur",
    "traductrice",
    "traduction",
    "translator",
    "translation",
    "illustrateur",
    "illustratrice",
    "illustration",
    "illustrator",
    "adaptateur",
    "adaptatrice",
    "adaptation",
    "adapter",
    "adaptor",
    "editeur",
    "editrice",
    "editor",
    "preface",
    "prefacier",
    "postface",
    "foreword",
    "afterword",
    "introduction",
    "contributeur",
    "contributor",
];
/// Before the name of somebody else, these are the work of that person: "préface de
/// Zoé Petit", "translated by Zoé Petit".
const WORKS: [&str; 17] = [
    "traduction",
    "traduit",
    "translation",
    "translated",
    "illustration",
    "illustre",
    "illustrated",
    "adaptation",
    "adapte",
    "adapted",
    "edite",
    "edited",
    "preface",
    "postface",
    "foreword",
    "afterword",
    "introduction",
];

const DISCS: [&str; 4] = ["cd", "disc", "disk", "disque"];
/// With numbers and no other word, these only count: "Track 3 of 12", "cd1_12".
pub const COUNTERS: [&str; 12] = [
    "track",
    "audiotrack",
    "piste",
    "plage",
    "file",
    "fichier",
    "cd",
    "disc",
    "disk",
    "disque",
    "of",
    "sur",
];
const PARTS: [&str; 3] = ["part", "partie", "teil"];
pub const VOLUMES: [&str; 9] =
    ["tome", "volume", "vol.", "vol", "book", "livre", "episode", "t", "#"];

/// Without spaces around it, and not longer than `limit` bytes.
pub fn clip(value: &str, limit: usize) -> String {
    let value = value.trim_matches(|c: char| c.is_whitespace() || c == '\0');
    value[..value.floor_char_boundary(limit)].to_owned()
}

/// The first four digits in a row: "2015-03-02", "02/03/2015".
pub fn year(date: &str) -> Option<i32> {
    let mut numbers = date.split(|c: char| !c.is_ascii_digit());
    let year = numbers.find(|number| number.len() >= 4)?;
    // Some programs write a date without any mark: "20150302".
    year.get(..4)?.parse().ok().filter(|year| (1000..=2999).contains(year))
}

/// The names in "A. Durand; B. Petit" or "A. Durand, B. Petit & C. Martin".
pub fn people(list: &str) -> Vec<String> {
    let mut people = Vec::new();
    let parts: Vec<_> = list.split([';', '\0']).flat_map(|part| part.split(" / ")).collect();
    // The comma is then inside a name: "Durand, Anne; Petit, Zoé Marie - traductrice".
    let has_marks = parts.len() > 1;
    for part in parts {
        // "Durand, Anne" is one person: a list has first names everywhere, or says
        // what somebody did, as in "Molière, Zoé Petit - traductrice".
        let names: Vec<_> = part.split(',').map(str::trim).collect();
        let has_role = |name: &&str| role(name).is_some_and(|(name, _)| name.contains(' '));
        let is_list = !has_marks && names.iter().any(has_role);
        if is_list || names.iter().all(|name| name.contains(' ')) {
            people.extend(names.iter().flat_map(|names| names.split(" & ")).map(clip_name));
        } else {
            people.extend(part.split(" & ").map(clip_name));
        }
    }
    people.retain(|name| !name.is_empty());
    people
}

fn clip_name(name: &str) -> String {
    clip(name, MAX_NAME)
}

/// The name in "Zoé Petit - traductrice" or "Anne Durand (préface de Zoé Petit)", and
/// whether this person wrote the book, as in the second one. `None` without a role.
fn role(name: &str) -> Option<(&str, bool)> {
    let has_written = |role: &str| {
        let key = text::key(role);
        let first = key.split(' ').next().unwrap_or_default().trim_end_matches('s');
        let words = role.split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty());
        // "traduction de l'anglais" and "illustration de couverture" name nobody.
        let names_another = words.clone().zip(words.skip(1)).any(|(word, next)| {
            match word.to_lowercase().as_str() {
                "par" | "by" => true,
                "de" | "d" => next.starts_with(char::is_uppercase) && next != "L",
                _ => false,
            }
        });
        let is_of_another = names_another && WORKS.contains(&first);
        (is_of_another || ROLES.contains(&first)).then_some(is_of_another)
    };
    let mut parts = DASHES.iter().chain(&[" ("]).filter_map(|mark| name.rsplit_once(mark));
    let (name, has_written) = parts.find_map(|(name, role)| Some((name, has_written(role)?)))?;
    Some((name.trim(), has_written)).filter(|(name, _)| !name.is_empty())
}

/// Only those who wrote: catalogues put everybody who worked on a book in the list
/// of its authors. If none of them wrote it, all stay. The roles leave the names.
pub fn writers(authors: &[String]) -> Vec<String> {
    let people: Vec<_> = authors.iter().map(|name| role(name).unwrap_or((name, true))).collect();
    let has_writer = people.iter().any(|(_, has_written)| *has_written);
    let writers = people.iter().filter(|(_, has_written)| *has_written || !has_writer);
    writers.map(|(name, _)| (*name).to_owned()).collect()
}

/// "Saga #2" is volume 2 of Saga.
pub fn volume(text: &str) -> Volume {
    let (name, number) = match text.rsplit_once('#') {
        Some((name, number)) if number.trim().starts_with(|c: char| c.is_ascii_digit()) => {
            (name, number)
        }
        _ => (text, ""),
    };
    Volume { name: clip_name(name.trim().trim_end_matches(',')), number: clip(number, 20) }
}

/// The number of a folder that holds one disc of a book: "CD1", "Disc 2 of 3".
pub fn disc(folder: &str) -> Option<u16> {
    let folder = text::fold(folder);
    let word = DISCS.iter().find(|word| folder.starts_with(**word))?;
    let rest = folder[word.len()..].trim_start_matches([' ', '-', '_', '.', '#']);
    let digits = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
    let whole = !rest[digits..].starts_with(char::is_alphanumeric);
    rest[..digits].parse().ok().filter(|_| whole)
}

/// "Title (Disc 2)" and "Title - CD 1" are the same book.
pub fn without_disc(album: &str) -> String {
    let album = clip_name(album);
    let words = [' ', '(', '[', ',', '-', '_'];
    for (at, _) in album.char_indices().rev().filter(|(_, c)| words.contains(c)) {
        let title = album[..at].trim_end_matches(words);
        if !title.is_empty() && disc(&album[at + 1..]).is_some() {
            return title.to_owned();
        }
    }
    album
}

/// "Title, part 2" and "Title, partie 3" are two files of one book, where
/// "Title, tome 2" is another book.
pub fn without_part(album: &str) -> String {
    let lower = album.to_lowercase();
    let part = PARTS.iter().filter_map(|word| lower.rfind(word)).max();
    let number = |at: usize| {
        let mut rest = lower[at..].trim_start_matches(char::is_alphabetic).trim_start();
        rest = rest.trim_end_matches([')', ']']);
        !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit())
    };
    match part.filter(|at| *at > 0 && number(*at)).and_then(|at| album.get(..at)) {
        Some(title) => title.trim_end_matches([' ', '(', '[', ',', '-']).to_owned(),
        None => album.to_owned(),
    }
}

/// Whether a title only counts, such as "Track 03", "cd1_12" or "012".
pub fn is_only_a_number(title: &str) -> bool {
    let key = text::key(title);
    let mut words = key.split(|c: char| c.is_ascii_digit() || c == ' ');
    let has_number = key.contains(|c: char| c.is_ascii_digit());
    let is_counter = |word: &str| word.is_empty() || COUNTERS.contains(&word);
    key.is_empty() || has_number && words.all(is_counter)
}

/// Reads "Author/Series/02 - Title" or "Author/Title". `path` is the folder of
/// the book, or its only file without the extension. The number of the volume
/// comes apart: the series may be known from elsewhere.
pub fn read(path: &str) -> (Metadata, String) {
    let mut folders = path.rsplit('/');
    let name = folders.next().unwrap_or_default();
    let (above, further) = (folders.next(), folders.next());
    let (series, author) = if further.is_some() { (above, further) } else { (None, above) };

    let (name, asin) = without_asin(name);
    let (number, year, title) = split_number(&name);
    let series = series.map(|name| Volume { name: clip_name(name), number: number.clone() });
    let metadata = Metadata {
        title: clip_name(if title.is_empty() { path } else { title }),
        authors: author.map(people).unwrap_or_default(),
        series: series.into_iter().collect(),
        year,
        asin,
        ..Metadata::default()
    };
    (metadata, number)
}

/// "Title [B0XXXXXXXX]" and "Title B0XXXXXXXX".
fn without_asin(name: &str) -> (String, Option<String>) {
    let is_asin = |word: &str| {
        let code = word.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit());
        word.len() == 10 && word.starts_with("B0") && code
    };
    let mut words = name.split(|c: char| !c.is_alphanumeric());
    let Some(asin) = words.find(|word| is_asin(word)) else { return (name.to_owned(), None) };
    let (before, after) = name.split_once(asin).unwrap_or((name, ""));
    let marks = [' ', '-', '_', '[', ']', '(', ')', '{', '}'];
    let title = format!("{} {}", before.trim_end_matches(marks), after.trim_start_matches(marks));
    (title.trim().to_owned(), Some(asin.to_owned()))
}

/// The number and the title in "02 - Title", "Tome 2 - Title" or "3. Title",
/// or the year in "1968 - Title".
fn split_number(name: &str) -> (String, Option<i32>, &str) {
    let nothing = (String::new(), None, name);
    let lower = name.to_ascii_lowercase();
    let word = VOLUMES.iter().find(|word| {
        let rest = lower.strip_prefix(**word).unwrap_or_default();
        rest.trim_start().starts_with(|c: char| c.is_ascii_digit())
    });
    let rest = name[word.map_or(0, |word| word.len())..].trim_start();
    let digits = |c: char| c.is_ascii_digit() || c == '.' || c == ',';
    let end = rest.find(|c| !digits(c)).unwrap_or(rest.len());
    let number = rest[..end].trim_end_matches(['.', ',']);
    let after = &rest[number.len()..];
    // "20 000 lieues" and "1984" are titles: a mark comes after a number.
    let marks = ['-', '–', '—', '.', ':', '_', ')', ','];
    let title = after.trim_start().trim_start_matches(marks).trim_start();
    if number.is_empty() || !after.trim_start().starts_with(marks) || title.is_empty() {
        return match word {
            // "Tome 2" is all that its folder says: a title, and a number.
            Some(_) if after.is_empty() && !number.is_empty() => (number.to_owned(), None, name),
            _ => nothing,
        };
    }
    match number.parse() {
        Ok(year @ 1800..=2099) if word.is_none() => (String::new(), Some(year), title),
        _ => (clip(number.trim_start_matches('0'), 20), None, title),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_name_a_book() {
        for (path, author, series, number, title) in [
            ("Zoé Durand/Saga/02 - Le Vent", "Zoé Durand", "Saga", "2", "Le Vent"),
            ("Zoé Durand/Saga/Tome 2.5 - Le Vent", "Zoé Durand", "Saga", "2.5", "Le Vent"),
            ("Romans/Zoé Durand/Saga/T03 - Le Vent", "Zoé Durand", "Saga", "3", "Le Vent"),
            ("Zoé Durand/Saga/Tome 4", "Zoé Durand", "Saga", "4", "Tome 4"),
            ("Zoé Durand/Saga/Le Vent", "Zoé Durand", "Saga", "", "Le Vent"),
            ("Zoé Durand/Tome 2 - Le Vent", "Zoé Durand", "", "", "Le Vent"),
            ("Zoé Durand/20 000 lieues", "Zoé Durand", "", "", "20 000 lieues"),
            ("Zoé Durand/1984", "Zoé Durand", "", "", "1984"),
            ("Zoé Durand/Tout est là", "Zoé Durand", "", "", "Tout est là"),
            ("Zoé Durand/T'es qui", "Zoé Durand", "", "", "T'es qui"),
            ("Le Vent", "", "", "", "Le Vent"),
        ] {
            let found = read(path).0;
            assert_eq!(found.title, title, "{path}");
            assert_eq!(found.authors.join("+"), author, "{path}");
            let volume = found.series.first().cloned().unwrap_or_default();
            assert_eq!((volume.name.as_str(), volume.number.as_str()), (series, number), "{path}");
        }
        assert_eq!(read("A/1968 - Le Vent").0.year, Some(1968));
        for name in ["Le Vent [B012345678]", "Le Vent B012345678", "[B012345678] Le Vent"] {
            let found = read(name).0;
            assert_eq!(
                (found.title.as_str(), found.asin.as_deref()),
                ("Le Vent", Some("B012345678"))
            );
        }
        assert_eq!(read("Le Vent BONJOURXYZ").0.asin, None);
        assert!(!read("[B012345678]").0.title.is_empty());
    }

    #[test]
    fn discs() {
        for (folder, number) in [
            ("CD1", Some(1)),
            ("CD 02", Some(2)),
            ("Disque 3", Some(3)),
            ("disc-10 of 12", Some(10)),
            ("Disk 1 - Début", Some(1)),
            ("Disc", None),
            ("CD1a", None),
            ("Discours 3", None),
            ("Discworld", None),
            ("Tome 1", None),
        ] {
            assert_eq!(disc(folder), number, "{folder}");
        }
        for album in ["Le Vent (Disc 2)", "Le Vent - CD 1", "Le Vent [CD03]", "Le Vent CD2 of 3"] {
            assert_eq!(without_disc(album), "Le Vent");
        }
        for album in ["Le Vent, tome 2", "CD 1", "Le Vent (2)", "Le disque-monde"] {
            assert_eq!(without_disc(album), album);
        }
    }

    #[test]
    fn parts_of_one_book() {
        for album in ["Le Vent, part 2", "Le Vent (Partie 3)", "Le Vent - Teil 12", "Le Vent"] {
            assert_eq!(without_part(album), "Le Vent", "{album}");
        }
        for album in ["Le Vent, tome 2", "Partie 1", "Le Départ", "Le Vent, partie remise"] {
            assert_eq!(without_part(album), album);
        }
    }

    #[test]
    fn lists_of_people() {
        for (list, names) in [
            ("Anne Durand, Jean Petit", vec!["Anne Durand", "Jean Petit"]),
            ("Durand, Anne", vec!["Durand, Anne"]),
            ("Anne Durand & Jean Petit", vec!["Anne Durand", "Jean Petit"]),
            ("Durand, Anne; Petit, Jean", vec!["Durand, Anne", "Petit, Jean"]),
            ("Molière", vec!["Molière"]),
            ("Molière, Zoé Petit - traductrice", vec!["Molière", "Zoé Petit - traductrice"]),
            // The comma is inside a name when there is another mark between the people.
            (
                "Durand, Anne; Petit, Zoé Marie - traductrice",
                vec!["Durand, Anne", "Petit, Zoé Marie - traductrice"],
            ),
            (
                "Durand, Anne / Petit, Zoé Marie - traductrice",
                vec!["Durand, Anne", "Petit, Zoé Marie - traductrice"],
            ),
            (" ; ", vec![]),
        ] {
            assert_eq!(people(list), names, "{list}");
        }
    }

    #[test]
    fn only_those_who_wrote_are_authors() {
        let writers = |list: &[&str]| -> Vec<String> {
            let list: Vec<_> = list.iter().map(|name| (*name).to_owned()).collect();
            super::writers(&list)
        };
        for name in [
            "Zoé Petit - traductrice",
            "Zoé Petit — Translator",
            "Zoé Petit – éditeurs",
            "Zoé Petit - traducteur Durand",
            "Zoé Petit - traductrice de Paul Roy",
            "Zoé Petit - traduction de l'anglais",
            "Zoé Petit - illustration de couverture",
            "Zoé Petit (préface de la nouvelle édition)",
            "Zoé Petit (illustratrice)",
            "Zoé Petit - préface",
        ] {
            assert_eq!(writers(&[name, "Anne Durand"]), ["Anne Durand"], "{name}");
            // Better than a book without anybody.
            assert_eq!(writers(&[name]), ["Zoé Petit"], "{name}");
        }
        for name in ["Jean-Marc Petit", "X - Y", "Petit - Durand", "Traductrice", " - traducteur"] {
            assert_eq!(writers(&[name, "Anne Durand"]), [name, "Anne Durand"]);
        }
        assert!(writers(&[]).is_empty());
        // The role is the one of somebody else.
        for name in [
            "Anne Durand - préface de Zoé Petit",
            "Anne Durand - préface et notes d’Hélène Petit",
            "Anne Durand (traduit par Zoé Petit)",
            "Anne Durand — traduit de l'anglais par Zoé Petit",
            "Anne Durand - Translated by Zoé Petit",
        ] {
            assert_eq!(writers(&["Paul Roy", name]), ["Paul Roy", "Anne Durand"], "{name}");
            assert_eq!(writers(&[name, "Zoé Petit - traductrice"]), ["Anne Durand"], "{name}");
        }
        assert_eq!(writers(&["Anne Durand - traduit", "Paul"]), ["Anne Durand - traduit", "Paul"]);
    }

    #[test]
    fn dates_volumes_and_titles() {
        assert_eq!((year("2015-03-02"), year("02/03/2015")), (Some(2015), Some(2015)));
        assert_eq!((year("20150302"), year("0000"), year("15")), (Some(2015), None, None));
        let two = Volume { name: "Saga".to_owned(), number: "2".to_owned() };
        assert_eq!((volume("Saga #2"), volume("Saga, #2")), (two.clone(), two));
        assert_eq!(volume("Agent #x").name, "Agent #x");
        assert!(is_only_a_number("Track 03") && is_only_a_number("012") && is_only_a_number(""));
        assert!(is_only_a_number("cd1_12") && is_only_a_number("Track 3 of 12"));
        assert!(!is_only_a_number("Chapitre 1") && !is_only_a_number("Trackers"));
        assert!(!is_only_a_number("Track") && !is_only_a_number("Sur"));
        assert_eq!(clip("é".repeat(10).as_str(), 5), "éé");
    }
}
