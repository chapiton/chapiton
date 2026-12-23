//! Whether two descriptions are the same book: a book that is there already is
//! never fetched again, whatever its edition.

use rusqlite::{Connection, OptionalExtension};

use super::Wanted;
use crate::{
    Result,
    import::matching::same_duration,
    metadata::{self, Metadata},
    scan::names::writers,
    services::audible,
    text::key,
};

/// The books of the library that have one of these titles. A missing one may be
/// asked for.
pub const IN_LIBRARY: &str = "select id, duration_ms, match_key from item
     where match_key in (?1, ?2, ?3) and missing_at is null order by id";

/// The requests for this title that go on. Another edition of one that was
/// refused, or that is done and gone since, is a new request.
pub const IN_REQUESTS: &str = "select id, duration_ms, match_key, metadata from request
     where match_key in (?1, ?2, ?3)
         and state in ('asked', 'searching', 'downloading', 'shelving', 'stopped') order by id";

/// The book of the library that is this one.
pub fn in_library(connection: &Connection, book: &Wanted) -> Result<Option<i64>> {
    if let Some(asin) = book.metadata.asin.as_deref()
        && let Some(item) = audible::in_library(connection, &[asin])?.get(asin)
    {
        return Ok(Some(*item));
    }
    let mut statement = connection.prepare_cached(IN_LIBRARY)?;
    let mut rows = statement.query(titles(&book.metadata))?;
    while let Some(row) = rows.next()? {
        let item = row.get(0)?;
        let there =
            Wanted { metadata: metadata::read(connection, item)?, duration_ms: row.get(1)? };
        if same_book(&there, book, &row.get::<_, String>(2)?) {
            return Ok(Some(item));
        }
    }
    Ok(None)
}

/// The request that is already there for this book. One that is done is over: its
/// book would have been found in the library.
pub fn in_requests(connection: &Connection, book: &Wanted) -> Result<Option<i64>> {
    let same = connection
        .prepare_cached("select id from request where asin = ?1 and state <> 'done'")?
        .query_row([&book.metadata.asin], |row| row.get(0))
        .optional()?;
    if same.is_some() {
        return Ok(same);
    }
    let mut statement = connection.prepare_cached(IN_REQUESTS)?;
    let mut rows = statement.query(titles(&book.metadata))?;
    while let Some(row) = rows.next()? {
        let metadata = row.get_ref(3)?.as_str().map_err(rusqlite::Error::from)?;
        let there = Wanted { metadata: serde_json::from_str(metadata)?, duration_ms: row.get(1)? };
        if same_book(&there, book, &row.get::<_, String>(2)?) {
            return Ok(Some(row.get(0)?));
        }
    }
    Ok(None)
}

/// The title, without what comes after it, and with the subtitle: a catalogue
/// and the files of a book often disagree about these.
fn titles(book: &Metadata) -> [String; 3] {
    let short = book.title.split([':', '(']).next().unwrap_or_default();
    [key(&book.title), key(short), key(&format!("{} {}", book.title, book.subtitle))]
}

/// Of two books that share a title, `title` for the one that is there. The
/// recording may be another one.
fn same_book(there: &Wanted, book: &Wanted, title: &str) -> bool {
    let (one, other) = (&there.metadata, &book.metadata);
    if other_language(&one.language, &other.language) || other_volume(one, other) {
        return false;
    }
    let knows_authors = !one.authors.is_empty() && !other.authors.is_empty();
    if knows_authors && !same_author(one, other) {
        return false;
    }
    // "Tides: The Return" is not "Tides": another form of the title proves
    // nothing alone, and neither does a title without an author.
    let is_sure = knows_authors && title == key(&other.title);
    is_sure || same_duration(there.duration_ms, book.duration_ms)
}

fn same_author(one: &Metadata, other: &Metadata) -> bool {
    // The catalogue also names the translator, who may have a book of this title too.
    let [one, other] = [one, other].map(|book| writers(book.authors.clone()));
    one.iter().any(|name| other.iter().any(|other| same_name(name, other)))
}

/// Only when both say it in the same way: tags write "French", "fra" or "fr".
fn other_language(one: &str, other: &str) -> bool {
    let code = |language: &str| {
        let language = language.trim().to_ascii_lowercase();
        (language.len() == 2).then_some(language)
    };
    matches!((code(one), code(other)), (Some(one), Some(other)) if one != other)
}

/// Both are in a series, with another number.
fn other_volume(one: &Metadata, other: &Metadata) -> bool {
    let number = |number: &str| number.trim().trim_start_matches('0').to_owned();
    one.series.iter().filter(|volume| !volume.number.is_empty()).any(|volume| {
        other.series.iter().any(|other| {
            !other.number.is_empty()
                && key(&other.name) == key(&volume.name)
                && number(&other.number) != number(&volume.number)
        })
    })
}

/// "J. R. R. Tolkien" is "JRR Tolkien", and "Herbert, Frank" is "Frank Herbert".
fn same_name(one: &str, other: &str) -> bool {
    let (one, other) = (key(one), key(other));
    let sorted = |name: &str| {
        let mut words: Vec<_> = name.split(' ').map(str::to_owned).collect();
        words.sort_unstable();
        words
    };
    one.replace(' ', "") == other.replace(' ', "") || sorted(&one) == sorted(&other)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metadata::Volume;

    fn book(author: &str, language: &str, volume: &str, minutes: i64) -> Wanted {
        let names = |name: &str| (!name.is_empty()).then(|| name.to_owned()).into_iter().collect();
        let series = vec![Volume { name: "Tides".to_owned(), number: volume.to_owned() }];
        let metadata = Metadata {
            authors: names(author),
            language: language.to_owned(),
            series,
            ..Metadata::default()
        };
        Wanted { metadata, duration_ms: minutes * 60_000 }
    }

    #[test]
    fn another_edition_is_the_same_book() {
        let wanted = book("J. R. R. Tolkien", "en", "2", 600);
        for (there, expected) in [
            (book("JRR Tolkien", "en", "2", 900), true),
            (book("Tolkien, J.R.R.", "English", "", 0), true),
            (book("j r r tolkien", "", "02", 600), true),
            (book("Ada Tolkien", "en", "2", 600), false),
            (book("J. R. R. Tolkien", "fr", "2", 600), false),
            (book("J. R. R. Tolkien", "en", "3", 600), false),
            // Without an author only the duration is left.
            (book("", "en", "2", 601), true),
            (book("", "en", "2", 700), false),
            (book("", "en", "2", 0), false),
        ] {
            let title = key(&there.metadata.title);
            assert_eq!(same_book(&there, &wanted, &title), expected, "{there:?}");
        }

        let by = |names: &[&str]| {
            let authors = names.iter().map(|name| (*name).to_owned()).collect();
            Metadata { authors, ..Metadata::default() }
        };
        let translated = by(&["Zoé Petit - traductrice", "Ada Fields"]);
        assert!(same_author(&by(&["Fields, Ada"]), &translated));
        assert!(same_author(&translated, &translated));
        assert!(same_author(&by(&["Zoé Petit"]), &by(&["Petit, Zoé - traductrice"])));
        // She also writes books of her own.
        assert!(!same_author(&by(&["Zoé Petit"]), &translated));
    }

    #[test]
    fn a_title_with_more_words_needs_the_same_duration() {
        let titled = |title: &str, minutes| {
            let mut book = book("Ada Fields", "en", "", minutes);
            title.clone_into(&mut book.metadata.title);
            book
        };
        let wanted = titled("Tides: The Return", 600);
        for (title, minutes, expected) in [
            ("Tides - the return", 900, true),
            ("Tides", 602, true),
            ("Tides", 900, false),
            ("Tides", 0, false),
        ] {
            let there = titled(title, minutes);
            let title = key(&there.metadata.title);
            assert!(titles(&wanted.metadata).contains(&title));
            assert_eq!(same_book(&there, &wanted, &title), expected, "{title} {minutes}");
        }
    }
}
