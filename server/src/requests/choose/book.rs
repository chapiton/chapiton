//! The book, in the form that the titles of releases are compared to.

use std::{cmp::Reverse, ops::Range};

use super::{
    title::{Kind, Mark, Number, Role, Text, Word, join, split},
    words::{ARTICLES, DICTIONARY, ENGLISH, JOINERS, LINKS, SERIES, Sense, has_sense},
};
use crate::{requests::Wanted, text::fold};

/// The name of a person, word by word.
#[derive(Debug)]
pub struct Name(pub Vec<String>);

impl Name {
    fn new(name: &str) -> Self {
        // "Durand, Anne" has its words in the other order.
        let name = match name.split_once(',') {
            Some((last, first)) => format!("{first} {last}"),
            None => name.to_owned(),
        };
        let mut words: Vec<_> = split(&name).into_iter().map(|word| word.text).collect();
        if words.len() > 1 && words.last().is_some_and(|word| word == "jr" || word == "sr") {
            words.pop();
        }
        Self(words)
    }

    pub fn last(&self) -> Option<&String> {
        self.0.last()
    }

    /// "Anne Durand" and "Durand Anne".
    pub fn orders(&self) -> [String; 2] {
        let (last, first) = self
            .0
            .split_last()
            .map_or((String::new(), &[][..]), |(last, first)| (last.clone(), first));
        [self.0.concat(), last + &first.concat()]
    }

    /// Whether a word is one of the name, or one or more of its initials.
    pub fn has(&self, text: &str) -> bool {
        let first = &self.0[..self.0.len().saturating_sub(1)];
        let initials: String = first.iter().filter_map(|word| word.chars().next()).collect();
        self.0.iter().any(|word| word == text) || initials.contains(text)
    }
}

#[derive(Debug)]
pub struct Series {
    name: String,
    /// Without "Le cycle de" and the like.
    short: String,
    pub number: Option<Number>,
}

/// One of the parts of a title that a release must have.
#[derive(Debug)]
pub struct Phrase {
    pub whole: String,
    /// Without its first article, if it has one.
    pub short: Option<String>,
    /// Without the name of the series that it starts with, then also without
    /// each of the small words that come next.
    pub after_series: Vec<String>,
}

/// The book, as the titles of releases are compared to it.
#[derive(Debug)]
pub struct Book {
    pub title: Vec<Phrase>,
    pub series: Vec<Series>,
    /// The series that has the name of the book.
    pub title_series: Option<usize>,
    pub authors: Vec<Name>,
    pub narrators: Vec<Name>,
    /// Other names that a release may give.
    pub known: Vec<String>,
    /// The same, for "Roman", which is also in the name of a genre.
    pub labels: Vec<String>,
    pub volumes: Vec<Number>,
    pub part: Option<Number>,
    /// It is several volumes at once.
    pub is_pack: bool,
    /// Its title looks like two books: "Zoé, La nuit" in the series "Zoé".
    pub is_like_two: bool,
    /// It is the first volume and has more behind the name of its series, which may
    /// be a subtitle: "The Lantern: A Story of Salt".
    pub may_be_cut: bool,
    /// It stands behind the name of its series, so it may be the subtitle of all the
    /// volumes: "The Lantern 2: A Story of Salt".
    pub may_be_shared: bool,
    /// Without this number, the title may be the one of another volume.
    pub needed: Option<Number>,
    /// Two letters, or as the catalogue writes it.
    pub language: String,
    pub is_foreign: bool,
    pub is_english: bool,
    /// In its subtitle.
    pub has_genre: bool,
}

impl Book {
    pub fn new(wanted: &Wanted) -> Self {
        let metadata = &wanted.metadata;
        let mut is_pack = false;
        let mut series = Vec::new();
        for volume in &metadata.series {
            let words = split(&volume.name);
            let number = series_number(&volume.number);
            is_pack |= matches!(number, Some((first, last)) if first < last);
            series.push(Series {
                name: join(&words),
                short: join(without_series_words(&words)),
                number: number.filter(|(first, last)| first == last).map(|(number, _)| number),
            });
        }
        // "Zoé Petit - traductrice" is not an author.
        let is_author = |name: &&String| !name.contains(" - ");
        let has_author = metadata.authors.iter().any(|name| is_author(&name));
        let (authors, others): (Vec<_>, Vec<_>) =
            metadata.authors.iter().partition(|name| !has_author || is_author(name));
        let person = |name: &String| Name::new(name.split(" - ").next().unwrap_or_default());
        let mut known: Vec<_> = others.into_iter().flat_map(|name| person(name).orders()).collect();
        let publisher = join(&split(&metadata.publisher));
        if !publisher.is_empty() {
            known.extend([format!("editions{publisher}"), format!("{publisher}editions")]);
        }
        known.push(publisher);
        known.extend([&metadata.asin, &metadata.isbn].into_iter().flatten().map(|code| fold(code)));

        let mut book = Self {
            title: Vec::new(),
            title_series: None,
            authors: authors.into_iter().map(person).filter(|name| !name.0.is_empty()).collect(),
            narrators: metadata.narrators.iter().map(person).collect(),
            known,
            labels: Vec::new(),
            volumes: series.iter().filter_map(|series| series.number).collect(),
            series,
            part: None,
            is_pack,
            is_like_two: false,
            may_be_cut: false,
            may_be_shared: false,
            needed: None,
            language: language(&metadata.language),
            is_foreign: metadata.title.chars().any(|c| c.is_alphabetic() && !c.is_ascii()),
            is_english: fold(&metadata.title).split(' ').any(|word| ENGLISH.contains(&word)),
            has_genre: Text::has_genre(&metadata.subtitle),
        };
        book.read_title(&metadata.title);
        book.read_subtitle(&metadata.subtitle);
        // The first volume often has the name of the series, and no number.
        let number = book.title_series.and_then(|series| book.series[series].number);
        book.needed = book.needed.or(number.filter(|number| *number != 100));
        book
    }

    /// Reads a title or a subtitle, where only the series is known.
    fn read(&self, text: &str) -> Text {
        let mut text = Text::of_book(text);
        for (name, role) in self.series_names() {
            text.claim(&name, role);
        }
        text.read_words();
        text.read_numbers(None);
        text.read_series_words(None);
        text
    }

    pub fn series_names(&self) -> Vec<(String, Role)> {
        let names = self.series.iter().enumerate().flat_map(|(rank, series)| {
            [&series.name, &series.short].map(|name| (name.clone(), Role::Series(rank)))
        });
        let mut names: Vec<_> = names.collect();
        names.sort_by_key(|(name, _)| Reverse(name.len()));
        names
    }

    /// Takes the volume out of "Les Nuits, tome 2" and "Les Nuits (Saga 2)".
    fn read_title(&mut self, title: &str) {
        let mut text = self.read(title);
        let segments = text.segments();
        let is_name = |range: &Range<usize>| {
            range.clone().any(|at| text.is_left(at))
                || (range.start == 0
                    && range.clone().any(|at| text.role(at).is_some_and(Role::is_technical)))
        };
        // "The Lantern: A Thriller" is "The Lantern", but "The Thriller" may be a title.
        let is_kind = |range: &Range<usize>| {
            let words: Vec<_> = range.clone().map(|at| text.text(at)).collect();
            range.start > 0
                && matches!(words[0], "a" | "an" | "un" | "une")
                && has_sense(&words[1..].join(" "), Sense::Genre)
        };
        let (kinds, mut names): (Vec<_>, Vec<_>) =
            segments.iter().filter(|range| is_name(range)).cloned().partition(is_kind);
        self.known.extend(kinds.into_iter().map(|range| join(&text.words[range])));
        let mut title_series = None;
        if names.is_empty() {
            // The series explains all of the title. "Lantern Saga" has no article,
            // but "The Lantern" keeps its own.
            let series = self.name_in_series(&text);
            title_series = series.as_ref().and_then(|name| text.series(name.start));
            // All of "The Lantern Trilogy" is not its first volume, "The Lantern".
            let mut words = series.iter().flat_map(|name| &text.words[name.clone()]);
            let is_pack = words.any(|word| has_sense(&word.text, Sense::Pack));
            if let Some(rank) = title_series.filter(|_| is_pack) {
                self.series[rank].short = self.series[rank].name.clone();
            }
            names.extend(series.map(|name| text.with_small_words(name)));
        }
        for range in &mut names {
            // "Les Nuits tome 2" and "Tome 2 Les Nuits", but not "Le Livre 2".
            let numbers = |at: &usize| text.role(*at) == Some(Role::Number);
            let end = range.end - range.clone().rev().take_while(numbers).count();
            let start = range.start + range.clone().take_while(numbers).count();
            let is_enough = |at: usize| !ARTICLES.contains(&text.text(at));
            if (start..end).any(is_enough) {
                *range = start..end;
            }
        }
        for range in &names {
            text.set(range.clone(), Role::Title);
        }
        self.is_like_two = text.has_two_books();
        let is_kept = |at: usize| names.iter().any(|range| range.contains(&at));
        let mut phrases: Vec<&[Word]> =
            names.iter().map(|range| &text.words[range.clone()]).collect();
        // "Tome 2" is a volume of the series, but "512" may be the title of the
        // fourth one.
        let is_volume = |mark: &Mark| self.volumes.contains(&mark.number);
        let is_other_number = !self.volumes.is_empty() && !text.marks.is_empty();
        let is_number = phrases.is_empty()
            && (self.series.is_empty() || (is_other_number && !text.marks.iter().any(is_volume)));
        if is_number {
            // Not all that is beside it: "512 (Texte intégral)".
            let numbers = text.runs(|role| role == Role::Number);
            let ends = numbers.first().zip(numbers.last()).map(|(a, b)| a.start..b.end);
            phrases.push(&text.words[ends.unwrap_or(0..text.words.len())]);
        }
        self.title = phrases.into_iter().map(|words| self.phrase(words)).collect();
        self.title_series = self.find_title_series().or(title_series);
        // "Les Marées, tome 2" and "(Tome 2 des Marées)", but not "2" in "Le Phare 2
        // (Les Marées)".
        let numbers: Vec<_> = self.series.iter().map(|series| series.number).collect();
        let is_of_series = |mark: &Mark| {
            // "Sector 51" is not the third volume of "Sector".
            let is_series = |at: usize| {
                let number = text.series(at).map(|series| numbers[series]);
                number.is_some_and(|number| number.is_none_or(|number| number == mark.number))
            };
            let has_only_series = |part: &Range<usize>| {
                part.contains(&mark.at) && part.clone().any(is_series) && !part.clone().any(is_kept)
            };
            (mark.at > 0 && is_series(mark.at - 1)) || segments.iter().any(has_only_series)
        };
        let start = names.first().map_or(0, |name| name.start);
        let is_behind_series = (0..start).any(|at| text.series(at).is_some());
        if !is_number {
            for mark in text.marks.iter().filter(|mark| !is_kept(mark.at)) {
                let is_beside = mark.at > 0 && is_kept(mark.at - 1);
                let is_needed = match (mark.series, self.title_series) {
                    // Without it, "Le Phare 2" is the first volume. But "Le Jour de sel
                    // (Les Royaumes 2)" has a title that no other volume has.
                    (_, series) if mark.number != 100 => series.is_some() || !is_of_series(mark),
                    // "Cendre, tome 1", but not "Cendre (Le cycle de Cendre 1)".
                    (Some(_), series) => series.is_some() && is_beside,
                    (None, Some(_)) => true,
                    // The number of a series that has another name is not needed.
                    (None, None) => !self.volumes.contains(&mark.number),
                };
                // A release always needs the part.
                self.may_be_shared |= mark.kind == Kind::Volume
                    && mark.number != 100
                    && !is_needed
                    && is_behind_series;
                self.add_number(mark, is_needed);
            }
            self.is_pack |= (0..text.words.len())
                .any(|at| text.role(at) == Some(Role::Pack) && !is_kept(at))
                || text.ranges.iter().any(|(at, ..)| !is_kept(*at));
        }
        let first = segments.first().and_then(|part| part.clone().find_map(|at| text.series(at)));
        self.may_be_cut = first
            .is_some_and(|series| self.series[series].number.is_none_or(|number| number == 100));
        if self.title.is_empty() {
            // "Tome 2" is the second volume of its series.
            self.title.extend(self.series.first().map(|series| Phrase {
                whole: series.name.clone(),
                short: Some(series.short.clone()),
                after_series: Vec::new(),
            }));
            self.title_series = self.find_title_series();
        }
    }

    /// The name of the book in "Le Phare : Le Cycle du Phare 1" and "The Lantern
    /// Saga, Book 1: The Lantern". It has none of the words that go with a series.
    fn name_in_series(&self, text: &Text) -> Option<Range<usize>> {
        let longest = self.series.iter().map(|series| series.name.len()).max()?;
        let mut names = Vec::new();
        for run in text.runs(|role| matches!(role, Role::Series(_))) {
            // One name may follow another one: "Le Phare (Le Phare 1)".
            let mut start = run.start;
            while start < run.end {
                let mut end = run.end;
                let mut name = String::new();
                for at in start..run.end {
                    name.push_str(&text.words[at].text);
                    if name.len() > longest {
                        break;
                    }
                    if self.series.iter().any(|series| name == series.name || name == series.short)
                    {
                        end = at + 1;
                    }
                }
                names.push(start..end);
                start = end;
            }
        }
        let first = names.first().and_then(|name| text.series(name.start));
        names.retain(|name| text.series(name.start) == first);
        let length = |name: &Range<usize>| {
            name.len() - usize::from(ARTICLES.contains(&text.text(name.start)))
        };
        // In "Lantern 1 - The Lantern", the first one is only the series.
        let has_number = |name: &Range<usize>| text.role(name.end) == Some(Role::Number);
        names.into_iter().min_by_key(|name| (length(name), has_number(name)))
    }

    fn find_title_series(&self) -> Option<usize> {
        let [phrase] = &self.title[..] else { return None };
        let names = [Some(&phrase.whole), phrase.short.as_ref()];
        let names = names.into_iter().flatten();
        self.series.iter().position(|series| {
            names.clone().any(|name| *name == series.name || *name == series.short)
        })
    }

    fn phrase(&self, words: &[Word]) -> Phrase {
        let has_article = words.len() > 1 && ARTICLES.contains(&words[0].text.as_str());
        let is_series = |at: &usize| {
            let start = join(&words[..*at]);
            self.series.iter().any(|series| start == series.name || start == series.short)
        };
        let after_series = (1..words.len()).rev().find(is_series).unwrap_or(words.len());
        let is_small = |word: &&Word| {
            [&ARTICLES[..], &JOINERS, &LINKS].iter().any(|list| list.contains(&word.text.as_str()))
        };
        // "et à la" is as long as it gets.
        let small = words[after_series..].iter().take(3).take_while(is_small).count();
        let starts = (after_series..=after_series + small).filter(|at| *at < words.len());
        Phrase {
            whole: join(words),
            short: has_article.then(|| join(&words[1..])),
            after_series: starts.map(|at| join(&words[at..])).collect(),
        }
    }

    fn add_number(&mut self, mark: &Mark, is_needed: bool) {
        if mark.kind == Kind::Part {
            self.part = Some(mark.number);
            return;
        }
        if let Some(series) = mark.series {
            self.series[series].number.get_or_insert(mark.number);
        }
        self.volumes.push(mark.number);
        if is_needed {
            self.needed = Some(mark.number);
        }
    }

    fn read_subtitle(&mut self, subtitle: &str) {
        let text = self.read(subtitle);
        let is_number = !(0..text.words.len()).any(|at| text.is_left(at));
        let has_number = !self.volumes.is_empty();
        for mark in &text.marks {
            if mark.kind == Kind::Part || !has_number {
                self.add_number(mark, is_number && mark.series.is_none());
            }
        }
        for range in text.segments() {
            if range.clone().any(|at| text.is_left(at)) {
                let name = join(&text.words[range]);
                let is_label = has_sense(&name, Sense::Label);
                if is_label { &mut self.labels } else { &mut self.known }.push(name);
            } else {
                self.is_pack |= range.clone().any(|at| text.role(at) == Some(Role::Pack));
            }
        }
    }
}

/// The first and the last volume that it is: "2", or "1-3" for a pack.
fn series_number(number: &str) -> Option<(Number, Number)> {
    let mut text = Text::new(number);
    text.read_numbers(None);
    let is_read = text.words.iter().all(|word| word.role == Role::Number);
    let mark = text.marks.first().map(|mark| (mark.number, mark.number));
    let range = text.ranges.first().map(|(_, first, last)| (*first, *last));
    range.or(mark).filter(|_| is_read)
}

fn without_series_words(words: &[Word]) -> &[Word] {
    let is = |list: &[&str], word: &Word| list.contains(&word.text.as_str());
    let small = |word: &&Word| is(&ARTICLES, word) || is(&JOINERS, word) || is(&SERIES, word);
    let start = words.iter().take_while(small).count();
    let has_series = |words: &[Word]| words.iter().any(|word| is(&SERIES, word));
    let start = match words.first() {
        _ if has_series(&words[..start]) => start,
        Some(first) if is(&ARTICLES, first) => 1,
        _ => 0,
    };
    let end = words.len() - words.iter().rev().take_while(|word| is(&SERIES, word)).count();
    if start < end { &words[start..end] } else { words }
}

/// "French", "fre" and "fr-FR" are "fr".
pub fn language(name: &str) -> String {
    let name = fold(name.trim());
    let named = DICTIONARY
        .iter()
        .find(|(sense, _, words)| *sense == Sense::Language && words.contains(&name.as_str()));
    match (named, name.split_once(['-', '_'])) {
        (Some((_, code, _)), _) => (*code).to_owned(),
        (None, Some((code, _))) if code.len() == 2 => code.to_owned(),
        _ => name,
    }
}
