//! What names say: those of folders and files, and the ways to write a list of
//! people, a volume or a disc.

use crate::{
    metadata::{Metadata, Volume},
    text,
};

/// Longer than any real title or name.
pub const MAX_NAME: usize = 500;

const DISCS: [&str; 4] = ["cd", "disc", "disk", "disque"];
const PARTS: [&str; 3] = ["part", "partie", "teil"];
const VOLUMES: [&str; 9] = ["tome", "volume", "vol.", "vol", "book", "livre", "episode", "t", "#"];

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
    for part in list.split([';', '\0']).flat_map(|part| part.split(" / ")) {
        // "Durand, Anne" is one person: a list has first names everywhere.
        let names: Vec<_> = part.split(',').map(str::trim).collect();
        if names.iter().all(|name| name.contains(' ')) {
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

/// Whether two titles may name the same book: one of them also says its series,
/// its author or what kind of copy it is. `authors` and `series` are the keys of
/// those that are known.
pub fn is_same_title(a: &str, b: &str, authors: &[String], series: &[String]) -> bool {
    let (a, b) = (main_title(a, authors, series), main_title(b, authors, series));
    let is_piece = |a: &str, b: &str| pieces(a, series).contains(&text::key(b));
    text::key(&a) == text::key(&b) || is_piece(&a, &b) || is_piece(&b, &a)
}

/// "Le Phare" in "Les Étés 2 - Le Phare (version longue)".
fn main_title(title: &str, authors: &[String], series: &[String]) -> String {
    let (mut main, mut rest) = (String::new(), title);
    while let Some((before, (note, after))) = rest
        .split_once(['(', '['])
        .and_then(|(before, note)| Some((before, note.split_once([')', ']'])?)))
    {
        main.push_str(before);
        // Unlike the others, the number of a volume makes another book.
        if volume_number(note).is_some() {
            main.push_str(", ");
            main.push_str(note);
        }
        rest = after;
    }
    main.push_str(rest);
    let main = main.replace(['–', '—'], "-");
    let mut parts: Vec<_> = main.split(" - ").collect();
    parts.retain(|part| !authors.contains(&text::key(part)));
    // A series often has the name of its first book.
    let is_title = |part: &&str| volume_number(part).is_none() && !is_series(part, series);
    if parts.iter().any(is_title) {
        parts.retain(|part| !is_series(part, series));
    }
    // The title comes last, before the number of a volume.
    let last = parts.iter().rposition(|part| volume_number(part).is_none()).unwrap_or_default();
    let found = parts[last..].join(", ");
    if text::key(&found).is_empty() { title.to_owned() } else { found }
}

/// The keys of what may be the title alone in "Title: subtitle", or in "Series,
/// tome 2: Title".
fn pieces(title: &str, series: &[String]) -> Vec<String> {
    let pieces: Vec<_> = title.split([':', ',']).collect();
    let is_title = |at: usize| match pieces.get(at + 1).and_then(|next| volume_number(next)) {
        Some(number) => number == "1",
        None => !is_series(pieces[at], series),
    };
    (0..pieces.len()).filter(|at| is_title(*at)).map(|at| text::key(pieces[at])).collect()
}

/// "Les Étés", "Les Étés 2" or "Les Étés tome 2", if it is one of them.
fn is_series(part: &str, series: &[String]) -> bool {
    let key = text::key(part);
    let name = key.trim_end_matches(|c: char| c.is_ascii_digit() || c == ' ');
    let word = VOLUMES.iter().find_map(|word| name.strip_suffix(word)?.strip_suffix(' '));
    [&key, name, word.unwrap_or(name)].iter().any(|name| series.iter().any(|known| known == name))
}

/// "2" in "tome 02", and nothing in "1984".
fn volume_number(piece: &str) -> Option<String> {
    let key = text::key(piece);
    let word = VOLUMES.iter().find_map(|word| key.strip_prefix(word));
    let number = word.unwrap_or(&key).trim();
    let is_number = !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit());
    let is_volume = is_number && (word.is_some() || number.len() < 4);
    is_volume.then(|| number.trim_start_matches('0').to_owned())
}

/// Whether a title only counts, such as "Track 03" or "012".
pub fn is_only_a_number(title: &str) -> bool {
    let key = text::key(title);
    let number = ["track ", "piste "].iter().find_map(|word| key.strip_prefix(word));
    number.unwrap_or(&key).bytes().all(|b| b.is_ascii_digit() || b == b' ')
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
    fn titles_of_one_book() {
        let authors = ["anne durand".to_owned()];
        let series = ["les etes", "dune"].map(str::to_owned);
        let is_same = |a, b| is_same_title(a, b, &authors, &series);
        for (a, b) in [
            ("Le Phare", "le phare"),
            ("Les Étés 2 - Le Phare", "Le Phare"),
            ("Anne Durand – Le Phare", "Les Étés, tome 2 : Le Phare"),
            ("Le Phare - Anne Durand", "Le Phare"),
            ("Le Phare - Les Étés 2", "Le Phare"),
            ("Le Phare - Les Étés, tome 2", "Le Phare"),
            ("Le Phare (version longue)", "Le Phare"),
            ("Le Phare [lu par Paul Petit] (2019)", "Le Phare (version longue)"),
            ("Le Phare : une histoire de la mer", "Le Phare"),
            ("Le Phare, roman", "Le Phare"),
            ("Dune, tome 1", "Dune"),
            ("Dune (Tome 01)", "Dune"),
            ("Dune (édition intégrale)", "Dune"),
            ("Anne Durand - Dune", "Dune"),
            ("Dune - Anne Durand", "Dune"),
            ("Fondation, tome 2 : Fondation et Empire", "Fondation et Empire"),
            ("1984", "Romans - 1984"),
        ] {
            assert!(is_same(a, b) && is_same(b, a), "{a} / {b}");
        }
        for (a, b) in [
            ("Dune", "Le Messie de Dune"),
            ("Fondation", "Fondation et Empire"),
            ("Un", "Un été"),
            ("Dune, tome 1", "Dune, tome 2"),
            ("Dune - Tome 1", "Dune - Tome 2"),
            ("Dune - Tome 2", "Le Vent - Tome 2"),
            ("Dune (Tome 1)", "Dune (Tome 2)"),
            ("Dune, tome 2", "Dune"),
            ("Dune (2)", "Dune"),
            ("Dune : Le Messie de Dune", "Dune"),
            ("Le Messie de Dune - Dune", "Dune"),
            ("Fondation - Seconde Fondation", "Fondation"),
            ("Fondation, tome 3 : Seconde Fondation", "Fondation"),
            ("Fondation, tome 3 : Seconde Fondation", "Fondation, tome 2 : Fondation et Empire"),
            ("Contes : La Clef", "Contes : Le Puits"),
            ("(Le Phare)", "(La Mer)"),
            ("Anne Durand - Le Phare", "Anne Durand - La Mer"),
        ] {
            assert!(!is_same(a, b) && !is_same(b, a), "{a} / {b}");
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
            (" ; ", vec![]),
        ] {
            assert_eq!(people(list), names, "{list}");
        }
    }

    #[test]
    fn dates_volumes_and_titles() {
        assert_eq!((year("2015-03-02"), year("02/03/2015")), (Some(2015), Some(2015)));
        assert_eq!((year("20150302"), year("0000"), year("15")), (Some(2015), None, None));
        let two = Volume { name: "Saga".to_owned(), number: "2".to_owned() };
        assert_eq!((volume("Saga #2"), volume("Saga, #2")), (two.clone(), two));
        assert_eq!(volume("Agent #x").name, "Agent #x");
        assert!(is_only_a_number("Track 03") && is_only_a_number("012") && is_only_a_number(""));
        assert!(!is_only_a_number("Chapitre 1") && !is_only_a_number("Trackers"));
        assert_eq!(clip("é".repeat(10).as_str(), 5), "éé");
    }
}
