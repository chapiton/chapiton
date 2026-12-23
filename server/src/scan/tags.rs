//! What the tags of a file say about its book. Every format has its own names
//! for the same thing: one table for each thing.

use super::names;
use crate::metadata::{Metadata, Volume};

/// Tags may hold anything, a whole book included.
const MAX_TEXT: usize = 20_000;
const MAX_TAGS: usize = 200;
/// People, genres or series. One tag has room for ten thousand names of one letter.
const MAX_VALUES: usize = 100;

// ID3 (MP3), then MP4, then the names that people write in full.
const ALBUM: &[&str] = &["TALB", "©alb", "ALBUM"];
const TITLE: &[&str] = &["TIT2", "©nam", "TITLE"];
const SUBTITLE: &[&str] = &["SUBTITLE", "TIT3"];
const AUTHOR: &[&str] =
    &["AUTHOR", "TPE2", "aART", "ALBUMARTIST", "ALBUM ARTIST", "TPE1", "©ART", "ARTIST"];
const NARRATOR: &[&str] =
    &["NARRATOR", "NARRATEDBY", "NARRATED BY", "READER", "©nrt", "TCOM", "©wrt", "COMPOSER"];
const SERIES: &[&str] = &["SERIES", "MVNM", "©mvn", "MOVEMENTNAME"];
const PART: &[&str] = &["SERIES PART", "SERIES SEQUENCE", "MVIN", "MOVEMENT"];
const DESCRIPTION: &[&str] = &["DESCRIPTION", "ldes", "desc", "©des", "TDES", "SYNOPSIS"];
const COMMENT: &[&str] = &["COMMENT", "©cmt"];
const PUBLISHER: &[&str] = &["TPUB", "©pub", "PUBLISHER", "LABEL"];
const YEAR: &[&str] = &["TDRC", "©day", "DATE", "YEAR", "TYER", "TDRL"];
const LANGUAGE: &[&str] = &["TLAN", "LANGUAGE"];
const GENRE: &[&str] = &["TCON", "©gen", "GENRE"];
const ASIN: &[&str] = &["ASIN", "AUDIBLE ASIN"];
const ISBN: &[&str] = &["ISBN"];
const DISC: &[&str] = &["TPOS", "DISCNUMBER", "DISC"];
const TRACK: &[&str] = &["TRCK", "TRACKNUMBER", "TRACK"];

/// What programs write when they know nothing.
const NOTHING: [&str; 5] =
    ["unknown", "unknown album", "unknown artist", "album inconnu", "artiste inconnu"];

/// A comment is often the name of the program that made the file. A long one
/// is what the book is about.
const LONG_COMMENT: usize = 100;

#[derive(Default)]
pub struct Tags(Vec<(String, String)>);

impl Tags {
    pub fn add(&mut self, name: &str, value: &str) {
        let value = names::clip(value, MAX_TEXT);
        let says_nothing = value.is_empty() || NOTHING.contains(&value.to_lowercase().as_str());
        if !says_nothing && self.0.len() < MAX_TAGS {
            self.0.push((name.replace(['-', '_'], " "), value));
        }
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn set_missing_title(&mut self, title: &str) {
        if self.title().is_empty() {
            self.add("TITLE", title);
        }
    }

    /// Every value of the first of these tags that has one.
    fn all(&self, names: &[&str]) -> Vec<&str> {
        let values = |name: &&str| -> Vec<&str> {
            let same = self.0.iter().filter(|(known, _)| known.eq_ignore_ascii_case(name));
            same.map(|(_, value)| value.as_str()).collect()
        };
        names.iter().map(values).find(|values| !values.is_empty()).unwrap_or_default()
    }

    fn one(&self, names: &[&str]) -> &str {
        self.all(names).first().copied().unwrap_or_default()
    }

    /// Of the file: often a chapter.
    pub fn title(&self) -> &str {
        self.one(TITLE)
    }

    /// Of the book, without the number of the disc.
    pub fn album(&self) -> String {
        names::without_disc(self.one(ALBUM))
    }

    pub fn disc(&self) -> Option<u16> {
        number(self.one(DISC))
    }

    pub fn track(&self) -> Option<u16> {
        number(self.one(TRACK))
    }

    pub fn metadata(&self) -> Metadata {
        let people =
            |names| self.all(names).into_iter().flat_map(names::people).take(MAX_VALUES).collect();
        let genres = self.all(GENRE).into_iter().flat_map(|all| all.split([';', ',', '/']));
        let text = |names| Some(self.one(names).to_owned()).filter(|text| !text.is_empty());
        let description = text(DESCRIPTION)
            .or_else(|| text(COMMENT).filter(|comment| comment.chars().count() >= LONG_COMMENT));

        // Several series are in the same order in both tags.
        let mut parts = self.one(PART).split(';');
        let series = self.one(SERIES).split(';').map(|series| {
            let volume = names::volume(series);
            let part = parts.next().unwrap_or_default().trim();
            if part.is_empty() { volume } else { Volume { number: part.to_owned(), ..volume } }
        });
        Metadata {
            title: self.album(),
            subtitle: self.one(SUBTITLE).to_owned(),
            authors: people(AUTHOR),
            narrators: people(NARRATOR),
            series: series.filter(|volume| !volume.name.is_empty()).take(MAX_VALUES).collect(),
            description: description.unwrap_or_default(),
            publisher: self.one(PUBLISHER).to_owned(),
            year: names::year(self.one(YEAR)),
            language: self.one(LANGUAGE).to_owned(),
            genres: genres.map(genre).filter(|name| !name.is_empty()).take(MAX_VALUES).collect(),
            asin: text(ASIN),
            isbn: text(ISBN),
        }
    }
}

/// "3" or "3/12".
fn number(text: &str) -> Option<u16> {
    text.split('/').next()?.trim().parse().ok()
}

/// "(101)Speech" is how old MP3 files write "Speech". A number alone says
/// nothing to anyone.
fn genre(text: &str) -> String {
    let text = text.trim();
    let numbered = text.strip_prefix('(').and_then(|rest| rest.split_once(')'));
    let name = match numbered {
        Some((number, name)) if number.bytes().all(|b| b.is_ascii_digit()) => name.trim(),
        _ => text,
    };
    if name.bytes().all(|b| b.is_ascii_digit()) { String::new() } else { name.to_owned() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tag_does_not_name_thousands_of_people() {
        let mut tags = Tags::default();
        for name in ["TPE1", "TCOM", "TCON", "SERIES"] {
            for _ in 0..3 {
                tags.add(name, &"a;".repeat(10_000));
            }
        }
        let found = tags.metadata();
        let counts =
            [found.authors.len(), found.narrators.len(), found.genres.len(), found.series.len()];
        assert_eq!(counts, [MAX_VALUES; 4]);
    }
}
