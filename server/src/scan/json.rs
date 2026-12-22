//! Reads the "metadata.json" that Audiobookshelf writes beside the files of a
//! book. Other programs write it too, each in its own way: what is not
//! understood is left out, and the rest is kept.

use std::{fs::File, io::Read, path::Path};

use serde_json::Value;

use super::names;
use crate::{
    Error, Result,
    metadata::{Metadata, Volume},
};

const MAX_SIZE: u64 = 4 * 1024 * 1024;
const MAX_TEXT: usize = 20_000;
const MAX_VALUES: usize = 100;
const MAX_CHAPTERS: usize = 10_000;

#[derive(Default)]
pub struct Json {
    pub metadata: Metadata,
    /// Where each one starts in the book.
    pub chapters: Vec<(i64, String)>,
}

pub fn read(path: &Path) -> Result<Json> {
    let mut text = String::new();
    File::open(path)?.take(MAX_SIZE + 1).read_to_string(&mut text)?;
    if text.len() as u64 > MAX_SIZE {
        return Err(Error::BadRequest("metadata.json is too large"));
    }
    parse(text.trim_start_matches('\u{feff}'))
}

fn parse(text: &str) -> Result<Json> {
    let all: Value = serde_json::from_str(text)?;
    // Old versions put everything but the chapters one level lower.
    let fields = all.get("metadata").filter(|value| value.is_object()).unwrap_or(&all);
    if !fields.is_object() {
        return Err(Error::BadRequest("metadata.json is not an object"));
    }
    let one = |name| fields.get(name).map(one).unwrap_or_default();
    let many = |name| fields.get(name).map(many).unwrap_or_default();
    let code = |name| Some(one(name)).filter(|code| !code.is_empty());
    let chapters = all.get("chapters").and_then(Value::as_array).into_iter().flatten();
    Ok(Json {
        metadata: Metadata {
            title: one("title"),
            subtitle: one("subtitle"),
            authors: many("authors"),
            narrators: many("narrators"),
            series: series(fields.get("series").unwrap_or(&Value::Null)),
            description: one("description"),
            publisher: one("publisher"),
            year: names::year(&one("publishedYear")).or_else(|| names::year(&one("publishedDate"))),
            language: one("language"),
            genres: many("genres"),
            asin: code("asin"),
            isbn: code("isbn"),
        },
        chapters: chapters.filter_map(chapter).take(MAX_CHAPTERS).collect(),
    })
}

/// A text, a number, or an object that has a name.
fn one(value: &Value) -> String {
    match value {
        Value::String(text) => names::clip(text, MAX_TEXT),
        Value::Number(number) => number.to_string(),
        Value::Object(fields) => fields.get("name").map(one).unwrap_or_default(),
        _ => String::new(),
    }
}

fn many(value: &Value) -> Vec<String> {
    let mut values = match value {
        Value::Array(values) => values.iter().take(MAX_VALUES).map(one).collect(),
        Value::String(text) => names::people(text),
        _ => Vec::new(),
    };
    values.retain(|value| !value.is_empty());
    values
}

fn series(value: &Value) -> Vec<Volume> {
    let volume = |value: &Value| {
        let volume = names::volume(&one(value));
        let number = value.get("sequence").map(one).unwrap_or_default();
        if number.is_empty() { volume } else { Volume { number, ..volume } }
    };
    let volumes = match value {
        Value::Array(values) => values.iter().take(MAX_VALUES).map(volume).collect(),
        value => vec![volume(value)],
    };
    volumes.into_iter().filter(|volume| !volume.name.is_empty()).collect()
}

fn chapter(value: &Value) -> Option<(i64, String)> {
    let start = value.get("start")?.as_f64().filter(|start| (0.0..1e7).contains(start))?;
    Some(((start * 1000.0).round() as i64, value.get("title").map(one).unwrap_or_default()))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_it_can() {
        let json = parse(
            r#"{ "title": " Le Vent ", "subtitle": null, "authors": ["Zoé Durand", 3, null, ""],
                 "narrators": "Anne Petit, Jean Petit", "publishedYear": 2015, "tags": [[]],
                 "series": ["Saga #2.5", { "name": "Cycle", "sequence": "3" }, null, "Seule"],
                 "genres": { "a": 1 }, "asin": "", "chapters": [
                    { "id": 0, "start": 0, "end": 1.5, "title": "Un" },
                    { "start": 1.5, "title": null }, { "title": "sans" }, { "start": -3 }, 7 ] }"#,
        )
        .unwrap();
        let found = json.metadata;
        assert_eq!((found.title.as_str(), found.subtitle.as_str()), ("Le Vent", ""));
        assert_eq!(found.authors, ["Zoé Durand", "3"]);
        assert_eq!(found.narrators, ["Anne Petit", "Jean Petit"]);
        assert_eq!((found.year, found.asin, found.genres.len()), (Some(2015), None, 0));
        let series: Vec<_> = found.series.iter().map(|v| (&*v.name, &*v.number)).collect();
        assert_eq!(series, [("Saga", "2.5"), ("Cycle", "3"), ("Seule", "")]);
        assert_eq!(json.chapters, [(0, "Un".to_owned()), (1500, String::new())]);

        let old = parse(r#"{ "metadata": { "title": "Ancien" }, "chapters": [] }"#).unwrap();
        assert_eq!(old.metadata.title, "Ancien");
        assert!(parse("[]").is_err() && parse("{").is_err());
    }
}
