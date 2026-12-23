//! The chapters of a book and their names. The files of a book often have its
//! title in their tags, and only their own names say which chapter each one is.

use super::{
    book::Track,
    names::{self, COUNTERS, DASHES, MAX_NAME, VOLUMES},
};
use crate::{
    metadata::Metadata,
    text::{fold, key},
};

/// What the page writes before the number of a chapter without a name.
const CHAPTERS: [&str; 2] = ["chapter", "chapitre"];
/// With a number, these are the name of a chapter, also in "Chapitre12".
const SECTIONS: [&str; 6] = ["chapter", "chapitre", "kapitel", "part", "partie", "teil"];
/// Between the number of a file and the rest of its name.
const MARKS: [char; 7] = ['-', '–', '—', '.', '_', ')', ']'];
/// Before the number of a file.
const TRACKS: [&str; 2] = ["track", "piste"];
/// Between a word and its number: "Lettre n°1".
const SIGNS: [&str; 3] = ["n°", "no", "no."];
/// How far a duration in a title may be from the one of the chapter.
const TOLERANCE_MS: u64 = 2000;

/// The first one starts with the book, none after its end. `known` are those of
/// the file beside the book: the best ones, if it has any.
pub fn of(tracks: &[Track], known: Vec<(i64, String)>, book: &Metadata) -> Vec<(i64, String)> {
    let end: i64 = tracks.iter().map(|track| track.duration_ms).sum();
    let mut chapters: Vec<_> = known.into_iter().filter(|(start, _)| *start < end).collect();
    if chapters.is_empty() {
        let mut start = 0;
        for (track, title) in tracks.iter().zip(titles(tracks, book)) {
            let inside = track.chapters.as_deref().unwrap_or_default();
            if inside.is_empty() && tracks.len() > 1 {
                chapters.push((start, title));
            }
            let inside = inside.iter().filter(|(at, _)| *at < track.duration_ms);
            chapters.extend(inside.map(|(at, title)| (start + at, title.clone())));
            start += track.duration_ms;
        }
    }
    chapters.sort_by_key(|(start, _)| *start);
    if let Some(first) = chapters.first_mut() {
        first.0 = 0;
    }
    chapters.dedup_by_key(|(start, _)| *start);
    let ends: Vec<_> = chapters.iter().skip(1).map(|(start, _)| *start).chain([end]).collect();
    for (index, ((start, title), end)) in chapters.iter_mut().zip(ends).enumerate() {
        let shorter = without_duration(title, end - *start, index + 1);
        *title = names::clip(shorter.as_deref().unwrap_or(title), MAX_NAME);
        if names::is_only_a_number(title) {
            // The page counts them in the language of the person.
            title.clear();
        }
    }
    chapters
}

/// Of the chapters that are a whole file: its tag, or its name if the tag says
/// nothing that the title of the book does not say.
fn titles(tracks: &[Track], book: &Metadata) -> Vec<String> {
    let tags = own(tracks.iter().map(|track| track.title.as_str()), book);
    let files = own(tracks.iter().map(|track| stem(&track.path)), book);
    let titles = tracks.iter().zip(tags).zip(files).map(|((track, tag), file)| {
        let is_own = !tag.is_empty() && key(&track.title) != key(&book.title);
        if is_own { track.title.clone() } else { file }
    });
    titles.collect()
}

fn stem(path: &str) -> &str {
    let name = path.rsplit_once('/').map_or(path, |(_, name)| name);
    name.rsplit_once('.').map_or(name, |(stem, _)| stem)
}

/// What each of these names says alone, without the number of its place and what
/// all of them repeat, such as the title of the book. Empty if it only counts.
fn own<'a>(names: impl Iterator<Item = &'a str> + Clone, book: &Metadata) -> Vec<String> {
    let has_spaces = names.clone().any(|name| name.contains(' '));
    let spaced = |name: &str| {
        // "02_la_lampe" has no other space, and "Le Phare -  01" has one more.
        let name = if name.contains(' ') { name.to_owned() } else { name.replace('_', " ") };
        let words: Vec<_> = name.trim().split(' ').filter(|word| !word.is_empty()).collect();
        words.join(" ")
    };
    let names: Vec<_> = names.map(spaced).collect();
    let names = names.iter().map(String::as_str).collect();
    // The number is before the title or after it. It leaves only once: the chapter
    // in "02 - 13 jours" is "13 jours".
    let title = &book.title;
    let names = without_repeated(without_number(without_repeated(names, title)), title);
    let only_count = only_count(&names, has_spaces, book);
    let is_empty = |name| only_count || names::is_only_a_number(name);
    names.into_iter().map(|name| if is_empty(name) { "" } else { name }.to_owned()).collect()
}

/// Whether only a number tells them apart, and the words before it are not a name that
/// somebody gave: they are tied to it, as in "PH-01" and "livre01", or are those of the
/// book, as in "Le Phare T1 01". "Jour 1" and "Livre 3" are such names.
fn only_count(names: &[&str], has_spaces: bool, book: &Metadata) -> bool {
    let names: Vec<_> = names.iter().map(|name| fold(name)).collect();
    let words = |name: &str| -> Vec<String> {
        let name = key(name);
        let words = name.split(|c: char| c.is_ascii_digit() || c == ' ');
        words.filter(|word| !word.is_empty()).map(str::to_owned).collect()
    };
    let Some(first) = names.first() else { return false };
    let same = words(first);
    if same.iter().any(|word| SECTIONS.contains(&word.trim_end_matches('s')))
        || names.iter().any(|name| words(name) != same)
    {
        return false;
    }
    let mut names: Vec<_> = names.iter().map(String::as_str).collect();
    let is_digit = |c: char| c.is_ascii_digit();
    loop {
        let start = start_of_number(&names);
        let (before, after) = names[0].split_at(start);
        // Another program wrote "ph_01", and "_" is a space here.
        let before = if has_spaces { before } else { before.trim_end() };
        let word = before.rsplit(' ').next().unwrap_or_default();
        // "Lettre n°1" is "Lettre 1".
        let sign = if SIGNS.contains(&word) { word.len() } else { 0 };
        let before = &before[..before.len() - sign];
        let is_tied = sign == 0
            && word.contains(char::is_alphabetic)
            && names.iter().all(|name| name[start..].starts_with(is_digit));
        if !is_tied {
            return is_the_book(before, book) && is_the_book(after, book);
        }
        // Another number may come later, with a name: "PH01 - Jour 1".
        names.iter_mut().for_each(|name| *name = name[start..].trim_start_matches(is_digit));
        if names.iter().all(|name| *name == names[0]) {
            return true;
        }
    }
}

/// Where the first number starts that is not the same in all of them.
fn start_of_number(names: &[&str]) -> usize {
    let shared = |one: &str, other: &str| {
        let same = one.char_indices().zip(other.chars()).find(|((_, a), b)| a != b);
        same.map_or(one.len().min(other.len()), |((at, _), _)| at)
    };
    let first = names[0];
    let end = names.iter().fold(first.len(), |end, name| shared(&first[..end], name));
    first[..end].trim_end_matches(|c: char| c.is_ascii_digit()).len()
}

/// Whether these words are all in the names of the book and of its people, or count.
/// "T1" does too, but not "Livre" without a number: it is a part of the book.
fn is_the_book(text: &str, book: &Metadata) -> bool {
    let is_digit = |c: char| c.is_ascii_digit();
    let series = book.series.iter().map(|series| &series.name);
    let names = [&book.title].into_iter().chain(series).chain(&book.authors).chain(&book.narrators);
    // "Le Phare" is also "LePhare".
    let names: Vec<_> = names
        .flat_map(|name| [name.as_str(), short(name)])
        .map(|name| (key(name), key(name).replace(|c| c == ' ' || is_digit(c), "")))
        .collect();
    let text = key(text);
    let mut words = text.split(' ').peekable();
    while let Some(whole) = words.next() {
        let word = whole.trim_end_matches(is_digit);
        let has_number =
            word != whole || words.peek().is_some_and(|next| next.starts_with(is_digit));
        let is_known = word.is_empty()
            || COUNTERS.contains(&word)
            || has_number && VOLUMES.contains(&word)
            || names.iter().any(|(name, tied)| tied == word || name.split(' ').any(|n| n == word));
        if !is_known {
            return false;
        }
    }
    true
}

/// "Le Phare: Les Marées 2" is often "Le Phare" in the names of its files.
fn short(title: &str) -> &str {
    title.split([':', '(']).next().unwrap_or_default()
}

fn without_repeated<'a>(mut names: Vec<&'a str>, book: &str) -> Vec<&'a str> {
    let titles = [key(book), key(short(book))];
    while let Some(shorter) = shorten(&names, &titles) {
        names = shorter;
    }
    names
}

/// Without the first thing that all of them repeat.
fn shorten<'a>(names: &[&'a str], titles: &[String]) -> Option<Vec<&'a str>> {
    let first = *names.first().filter(|name| !name.is_empty())?;
    let whole = key(first);
    all(names, |name| (key(name) == whole).then_some(""))
        .or_else(|| {
            let same = key(first_part(first)?.0);
            all(names, |name| Some(first_part(name).filter(|(part, _)| key(part) == same)?.1))
        })
        .or_else(|| {
            let same = key(last_part(first)?.1);
            all(names, |name| Some(last_part(name).filter(|(_, part)| key(part) == same)?.0))
        })
        .or_else(|| titles.iter().find_map(|title| all(names, |name| after_title(name, title))))
}

/// What `rest` leaves of each name, if it finds something to take from all of them.
fn all<'a>(names: &[&'a str], rest: impl Fn(&'a str) -> Option<&'a str>) -> Option<Vec<&'a str>> {
    names.iter().map(|name| rest(name)).collect()
}

/// "Le Phare" and the rest in "Le Phare - 01 - La mer".
fn first_part(name: &str) -> Option<(&str, &str)> {
    let parts = DASHES.iter().filter_map(|dash| name.split_once(dash));
    parts.min_by_key(|(part, _)| part.len())
}

fn last_part(name: &str) -> Option<(&str, &str)> {
    let parts = DASHES.iter().filter_map(|dash| name.rsplit_once(dash));
    parts.min_by_key(|(_, part)| part.len())
}

/// "03" in "Le Phare 03", but nothing in "Le Phare du nord": that is another title.
fn after_title<'a>(name: &'a str, title: &str) -> Option<&'a str> {
    let ends = name.char_indices().filter(|(_, c)| !c.is_alphanumeric()).map(|(at, _)| at);
    let end = ends.chain([name.len()]).find(|end| key(&name[..*end]) == title)?;
    let rest = name[end..].trim_start_matches([' ', ',', ':']);
    let rest = rest.trim_start_matches(MARKS).trim_start();
    (!title.is_empty() && !rest.starts_with(char::is_alphabetic)).then_some(rest)
}

/// Without the number that puts the files in order: "03 - La mer", "1-03 La mer".
/// A space alone after it says nothing, as in "12 hommes", unless all of them have
/// a number and the first one is 1.
fn without_number(names: Vec<&str>) -> Vec<&str> {
    let skip = |rest| str::trim_start_matches(rest, |c| c == ' ' || MARKS.contains(&c));
    let in_disc = |name| number(number(name)?.1.strip_prefix(['-', '.'])?);
    let simple = |name| Some(skip(number(name)?.1));
    let marked = |name| {
        let mut rest = number(name)?.1.trim_start().chars();
        // "20.000 pas" is not number 20.
        let is_mark = rest.next().is_none_or(|c| MARKS.contains(&c))
            && !rest.next().is_some_and(|c| c.is_ascii_digit());
        if is_mark { simple(name) } else { None }
    };
    let is_first = |found: Option<(u32, &str)>| found.is_some_and(|(number, _)| number <= 1);
    let first = names.first().copied().unwrap_or_default();
    all(&names, |name| Some(skip(in_disc(name)?.1)))
        .filter(|_| is_first(in_disc(first)))
        .or_else(|| all(&names, simple).filter(|_| is_first(number(first))))
        .unwrap_or_else(|| names.iter().map(|name| marked(name).unwrap_or(name)).collect())
}

/// The number at the start of a name, and the rest: "03", "(03)", "[03]", "#3" or
/// "Track 03". A year is no number.
fn number(name: &str) -> Option<(u32, &str)> {
    let (before, name) = name.split_at(name.find(|c: char| c.is_ascii_digit())?);
    let end = name.find(|c: char| !c.is_ascii_digit()).unwrap_or(name.len());
    let (digits, rest) = name.split_at(end);
    let is_alone = match before {
        "(" => rest.starts_with(')'),
        "[" => rest.starts_with(']'),
        "" | "#" => !rest.starts_with(char::is_alphabetic),
        word => TRACKS.contains(&key(word).as_str()) && !rest.starts_with(char::is_alphabetic),
    };
    let number = digits.parse().ok()?;
    let is_year = digits.len() == 4 && (1800..=2099).contains(&number);
    (is_alone && !is_year).then_some((number, rest))
}

/// "Chapter 001 - 00:06:44" is a number and the duration, written by a program. It
/// becomes "Chapter 1", or nothing at that place of the book: the page writes the
/// same. `None` for any other title, also one with another time: "Jour 3 - 08:15".
fn without_duration(title: &str, duration_ms: i64, place: usize) -> Option<String> {
    let title = title.trim_end_matches([' ', ')', ']']);
    let (before, time) = title.rsplit_once(|c: char| !c.is_ascii_digit() && c != ':')?;
    let mut seconds: i64 = 0;
    for part in time.split(':') {
        seconds = seconds.checked_mul(60)?.checked_add(part.parse().ok()?)?;
    }
    let before = before.trim_end_matches(|c: char| !c.is_alphanumeric());
    let (word, number) = before.split_at(before.find(|c: char| c.is_ascii_digit())?);
    let (word, number) = (word.trim_end(), number.parse::<usize>().ok()?);
    let is_duration = time.contains(':')
        && seconds.checked_mul(1000)?.abs_diff(duration_ms) <= TOLERANCE_MS
        && word.chars().all(char::is_alphabetic);
    let is_on_the_page = number == place && CHAPTERS.contains(&key(word).as_str());
    is_duration.then(|| if is_on_the_page { String::new() } else { format!("{word} {number}") })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metadata::Volume;

    const MINUTE: i64 = 60 * 1000;

    /// The names of the chapters of a book whose files have these tags and names.
    fn named(book: &str, files: &[(&str, &str)]) -> Vec<String> {
        let track = |(title, path): &(&str, &str)| Track {
            title: (*title).to_owned(),
            path: format!("Zoé Durand/{path}.mp3"),
            duration_ms: MINUTE,
            chapters: Some(Vec::new()),
            ..Track::default()
        };
        let tracks: Vec<_> = files.iter().map(track).collect();
        let book = Metadata {
            title: book.to_owned(),
            authors: vec!["Zoé Durand".to_owned()],
            narrators: vec!["Luc Petit".to_owned()],
            series: vec![Volume { name: "Les Marées".to_owned(), number: String::new() }],
            ..Metadata::default()
        };
        of(&tracks, Vec::new(), &book).into_iter().map(|(_, title)| title).collect()
    }

    /// The same for files whose tags only have the title of the book.
    fn named_by_files<const N: usize>(files: [&str; N]) -> Vec<String> {
        named("Le Phare", &files.map(|file| ("Le Phare", file)))
    }

    #[test]
    fn a_file_names_its_chapter_without_its_number() {
        for (files, chapters) in [
            (["01 - Le départ", "02 - 13 jours"], ["Le départ", "13 jours"]),
            (["CD1/001 – Chapitre 1", "CD2/001 – Chapitre 2"], ["Chapitre 1", "Chapitre 2"]),
            (["1. Le départ", "2. M. Petit (1 sur 3)"], ["Le départ", "M. Petit (1 sur 3)"]),
            (["01_le_départ", "02_la_mer"], ["le départ", "la mer"]),
            (["01 Le départ", "02 La mer"], ["Le départ", "La mer"]),
            (["1-01 Le départ", "2-01 La mer"], ["Le départ", "La mer"]),
            (["01-13 jours", "02-12 hommes"], ["13 jours", "12 hommes"]),
            // One of them has no number.
            (["02 - La mer", "Bonus"], ["La mer", "Bonus"]),
            (["(01) Le départ", "(02) La mer"], ["Le départ", "La mer"]),
            (["[01] Le départ", "Bonus"], ["Le départ", "Bonus"]),
            (["#1 Le départ", "#2 La mer"], ["Le départ", "La mer"]),
            (["Track 01 - Le départ", "Piste 02 La mer"], ["Le départ", "La mer"]),
            (["(1 sur 2) Un", "(2 sur 2) Un, fin"], ["(1 sur 2) Un", "(2 sur 2) Un, fin"]),
            (["Partie 1 - Un", "Partie 2 - Deux"], ["Partie 1 - Un", "Partie 2 - Deux"]),
            // These are not the places of the files.
            (["12 hommes", "13 femmes"], ["12 hommes", "13 femmes"]),
            (["1er départ", "2e départ"], ["1er départ", "2e départ"]),
            (["1914 - La guerre", "1918 - La paix"], ["1914 - La guerre", "1918 - La paix"]),
            (["20.000 pas", "La mer"], ["20.000 pas", "La mer"]),
        ] {
            assert_eq!(named_by_files(files), chapters, "{files:?}");
        }
    }

    #[test]
    fn what_all_the_files_repeat_names_no_chapter() {
        for (files, chapters) in [
            (["Le Phare - 0001 - Un", "Le Phare - 0002 - Deux"], ["Un", "Deux"]),
            (["01 LE PHARE - Un", "02 Le phare - Deux"], ["Un", "Deux"]),
            (["Zoé Durand - Saga 2 - 01 - Un", "Zoe Durand - Saga 2 - 02 - Deux"], ["Un", "Deux"]),
            (["1 - Un - Le Phare - Zoé", "2 - Deux - Le Phare - Zoé"], ["Un", "Deux"]),
            (["Le Phare (Un)", "Le Phare (Deux)"], ["(Un)", "(Deux)"]),
            // One of the spaces is there twice.
            (["Le Phare -  01 - Un", "Le Phare -  02 - Deux"], ["Un", "Deux"]),
            // Only one of them has the title of the book, or it is a longer title.
            (["01 - Le Phare", "02 - La Mer"], ["Le Phare", "La Mer"]),
            (["Le Phare du nord", "Le Phare du sud"], ["Le Phare du nord", "Le Phare du sud"]),
        ] {
            assert_eq!(named_by_files(files), chapters, "{files:?}");
        }
    }

    #[test]
    fn a_name_that_only_counts_stays_empty() {
        for files in [
            ["01", "02"],
            ["track 07", "track 08"],
            ["01 - Piste 1", "02 - Piste 2"],
            ["cd1_12", "cd2_01"],
            ["Le Phare 01", "Le Phare 02"],
            ["01 - Le Phare", "02 - Le Phare"],
            ["Le Phare--0001", "Le Phare--0002"],
            ["01 - Saga - 1", "02 - Saga - 2"],
            ["Le Phare (1 sur 2)", "Le Phare (2 sur 2)"],
            ["Plage 1", "Plage 2"],
            ["File 1", "File 2"],
            ["Fichier 1", "Fichier 2"],
        ] {
            assert_eq!(named_by_files(files), ["", ""], "{files:?}");
        }
        let book = "Le Phare: Les Marées 2";
        assert_eq!(named(book, &[(book, "Le Phare 01"), (book, "Le Phare 02")]), ["", ""]);
    }

    #[test]
    fn a_word_and_a_number_are_a_name_if_a_person_wrote_them() {
        for files in [
            // A word that touches the number, or is tied to it.
            ["livre01", "livre02"],
            ["PH-01", "PH-02"],
            ["01 - ph_09", "02 - ph_10"],
            ["ph_01", "ph_02"],
            ["01_ph_01", "02_ph_02"],
            ["PartieUnLu1 fin", "PartieUnLu2 fin"],
            ["D1T09", "D2T01"],
            ["n°1", "n°2"],
            // The names of the book and of its people.
            ["LePhare 01", "LePhare 02"],
            ["Le Phare T1 01", "Le Phare T1 02"],
            ["Le Phare Tome 1 09", "Le Phare Tome 1 10"],
            ["Phare CD1 01", "Phare CD1 02"],
            ["Durand 1", "Durand 2"],
            ["Marées 2 Luc Petit 1", "Marées 2 Luc Petit 2"],
            ["Zoé Durand, Le Phare 1", "Zoé Durand, Le Phare 2"],
            ["PH01 - Le Phare 1", "PH02 - Le Phare 2"],
            ["Le Phare T 1-01", "Le Phare T 1-02"],
            ["Durand", "Durand 2"],
        ] {
            assert_eq!(named_by_files(files), ["", ""], "{files:?}");
            let tags = files.map(|tag| (tag, "01 - Le Phare"));
            assert_eq!(named("Le Phare", &tags), ["", ""], "{files:?}");
        }
        for files in [
            ["Jour 1", "Jour 2"],
            ["Jour 9", "Jour 10"],
            ["Acte 2", "Acte 3"],
            ["Livre 3", "Livre 4"],
            ["Le Phare Livre 1", "Le Phare Livre 2"],
            ["Le Phare, jour 1", "Le Phare, jour 2"],
            ["Jour 1 (1-3)", "Jour 2 (4-6)"],
            ["1h du matin", "2h du matin"],
            ["Lettre n°1", "Lettre n°2"],
            ["La mer", "La mer 2"],
            // The name is after the number of the file.
            ["PH01 - Jour 1", "PH02 - Jour 2"],
            ["CD1-01 Jour 1", "CD1-02 Jour 2"],
            ["Partie 12", "Partie 13"],
            // The page would write another number.
            ["Chapitre12", "Chapitre13"],
            ["Chapitres 1 à 5", "Chapitres 6 à 12"],
            ["PH-01", "PH-02 fin"],
        ] {
            assert_eq!(named_by_files(files), files);
            let tags = files.map(|tag| (tag, "01 - Le Phare"));
            assert_eq!(named("Le Phare", &tags), files);
        }
        assert_eq!(named_by_files(["01 - Jour 1", "02 - Jour 2"]), ["Jour 1", "Jour 2"]);
    }

    #[test]
    fn a_tag_comes_before_the_name_of_its_file() {
        let files = [("3. Le port", "01 - a"), ("Le Phare", "02 - b"), ("Track 03", "03 - c")];
        assert_eq!(named("Le Phare", &files), ["3. Le port", "b", "c"]);
        // The title of the book and a number is no name either.
        let files = [("Le Phare 1", "01 - a"), ("Le Phare 2", "02 - b")];
        assert_eq!(named("Le Phare", &files), ["a", "b"]);
        assert_eq!(named("Le Phare", &[("PH-01", "01 - a"), ("PH-02", "02 - b")]), ["a", "b"]);
        // Nobody knows the title of this one, but all the files have it.
        assert_eq!(named("", &[("Le Phare", "01 - a"), ("Le Phare", "02 - b")]), ["a", "b"]);
        assert_eq!(named("", &[("", "01 - a"), ("", "02 - b")]), ["a", "b"]);
    }

    #[test]
    fn chapters_are_in_order_and_inside_the_book() {
        let chapters = |list: &[(i64, &str)]| -> Vec<(i64, String)> {
            list.iter().map(|(start, title)| (*start, (*title).to_owned())).collect()
        };
        let inside = [(500, "Un"), (30_000, "Deux"), (MINUTE, "Après la fin")];
        let track = |inside: &[(i64, &str)]| Track {
            duration_ms: MINUTE,
            chapters: Some(chapters(inside)),
            ..Track::default()
        };
        let tracks = [track(&inside), track(&inside)];
        let expected = [(0, "Un"), (30_000, "Deux"), (60_500, "Un"), (90_000, "Deux")];
        let book = Metadata::default();
        assert_eq!(of(&tracks, Vec::new(), &book), chapters(&expected));
        let known = [(MINUTE, "Deux"), (500, "Un"), (MINUTE, "Encore"), (2 * MINUTE, "Après")];
        let expected = [(0, "Un"), (MINUTE, "Deux")];
        assert_eq!(of(&tracks, chapters(&known), &book), chapters(&expected));
    }

    #[test]
    fn a_number_and_the_duration_are_no_title() {
        let chapters = |titles: &[&str]| -> Vec<String> {
            let inside = titles.iter().zip(0..).map(|(title, at)| (at * MINUTE, (*title).into()));
            let duration_ms = titles.len() as i64 * MINUTE;
            let chapters = Some(inside.collect());
            let track = Track { duration_ms, chapters, ..Track::default() };
            let book = Metadata::default();
            of(&[track], Vec::new(), &book).into_iter().map(|(_, title)| title).collect()
        };
        // The page writes the number of the chapter itself.
        let titles = ["Chapter 001 - 00:01:00", "Chapitre 2 (1:01)", "003 - 00:00:59"];
        assert_eq!(chapters(&titles), ["", "", ""]);
        // It would write another one.
        let titles = ["Prologue", "Chapter 001 - 00:01:00", "Partie 03 - 00:01:00"];
        assert_eq!(chapters(&titles), ["Prologue", "Chapter 1", "Partie 3"]);
        // These times say something else.
        let titles = [
            "Jour 1 - 08:15",
            "Le train de 1:00",
            "Minuit, 00:01:00",
            "Partie 4 - 60",
            "Le train 5 - 1:00",
        ];
        assert_eq!(chapters(&titles), titles);
    }
}
