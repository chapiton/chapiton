//! What is known about a book. The scan, the corrections made by hand and the
//! import all write it here, so that the lists, the series, the people and the
//! search always say the same thing.

use std::collections::HashSet;

use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::{
    Error, Result,
    app::now_ms,
    text::{fold, key, sort_key},
};

/// Sorts after every number, for a book of a series that has none.
const NO_NUMBER: f64 = 1e9;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Metadata {
    pub title: String,
    pub subtitle: String,
    pub authors: Vec<String>,
    pub narrators: Vec<String>,
    pub series: Vec<Volume>,
    pub description: String,
    pub publisher: String,
    pub year: Option<i32>,
    pub language: String,
    pub genres: Vec<String>,
    pub asin: Option<String>,
    pub isbn: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Volume {
    pub name: String,
    /// As written: "2", "2.5", or empty.
    pub number: String,
}

pub fn read(connection: &Connection, item: i64) -> Result<Metadata> {
    let mut metadata = connection
        .prepare_cached(
            "select title, subtitle, description, publisher, year, language, genres, asin, isbn
             from item left join item_detail on item_id = id where id = ?1",
        )?
        .query_row([item], |row| {
            Ok(Metadata {
                title: row.get(0)?,
                subtitle: row.get(1)?,
                description: row.get::<_, Option<_>>(2)?.unwrap_or_default(),
                publisher: row.get::<_, Option<_>>(3)?.unwrap_or_default(),
                year: row.get(4)?,
                language: row.get::<_, Option<_>>(5)?.unwrap_or_default(),
                genres: parse(row.get::<_, Option<String>>(6)?),
                asin: row.get(7)?,
                isbn: row.get(8)?,
                ..Metadata::default()
            })
        })
        .optional()?
        .ok_or(Error::NotFound)?;
    let mut people = connection.prepare_cached(
        "select role, name from item_person join person on person.id = person_id
         where item_id = ?1 order by item_person.position",
    )?;
    let mut rows = people.query([item])?;
    while let Some(row) = rows.next()? {
        match row.get_ref(0)?.as_str().map_err(rusqlite::Error::from)? {
            "author" => metadata.authors.push(row.get(1)?),
            _ => metadata.narrators.push(row.get(1)?),
        }
    }
    metadata.series = connection
        .prepare_cached(
            "select name, label from item_series join series on series.id = series_id
             where item_id = ?1 order by series_id",
        )?
        .query_map([item], |row| Ok(Volume { name: row.get(0)?, number: row.get(1)? }))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(metadata)
}

/// Replaces everything that was known about a book that exists already.
pub fn write(t: &Transaction, item: i64, new: &Metadata) -> Result<()> {
    let title = new.title.trim();
    if title.is_empty() {
        return Err(Error::BadRequest("a book needs a title"));
    }
    let sort_title = sort_key(title);
    let authors = distinct(&new.authors);
    let narrators = distinct(&new.narrators);
    let library: i64 = t
        .prepare_cached(
            "update item set title = ?2, sort_title = ?3, match_key = ?4, subtitle = ?5,
                 author = ?6, asin = ?7, isbn = ?8, updated_at = ?9
             where id = ?1 returning library_id",
        )?
        .query_row(
            params![
                item,
                title,
                sort_title,
                key(title),
                new.subtitle.trim(),
                authors.join(", "),
                filled(&new.asin),
                filled(&new.isbn),
                now_ms()
            ],
            |row| row.get(0),
        )
        .optional()?
        .ok_or(Error::NotFound)?;
    t.prepare_cached(
        "insert into item_detail (item_id, description, publisher, year, language, genres)
         values (?1, ?2, ?3, ?4, ?5, ?6)
         on conflict (item_id) do update set description = excluded.description,
             publisher = excluded.publisher, year = excluded.year,
             language = excluded.language, genres = excluded.genres",
    )?
    .execute(params![
        item,
        new.description.trim(),
        new.publisher.trim(),
        new.year,
        new.language.trim(),
        json(&distinct(&new.genres))?
    ])?;

    t.prepare_cached("delete from item_person where item_id = ?1")?.execute([item])?;
    for (role, names) in [("author", &authors), ("narrator", &narrators)] {
        for (position, name) in names.iter().enumerate() {
            let person: i64 = t
                .prepare_cached(
                    "insert into person (library_id, role, name, key, sort_name)
                     values (?1, ?2, ?3, ?4, ?5)
                     on conflict (library_id, role, key) do update set key = key returning id",
                )?
                .query_row(params![library, role, name, key(name), sort_name(name)], |row| {
                    row.get(0)
                })?;
            t.prepare_cached("insert into item_person values (?1, ?2, ?3, ?4)")?
                .execute(params![person, sort_title, item, position as i64])?;
        }
    }

    t.prepare_cached("delete from item_series where item_id = ?1")?.execute([item])?;
    let mut seen = HashSet::new();
    for volume in &new.series {
        let (name, number) = (volume.name.trim(), volume.number.trim());
        if name.is_empty() || !seen.insert(key(name)) {
            continue;
        }
        let series: i64 = t
            .prepare_cached(
                "insert into series (library_id, name, key, sort_name) values (?1, ?2, ?3, ?4)
                 on conflict (library_id, key) do update set key = key returning id",
            )?
            .query_row(params![library, name, key(name), sort_key(name)], |row| row.get(0))?;
        t.prepare_cached("insert into item_series values (?1, ?2, ?3, ?4, ?5)")?
            .execute(params![series, order(number), sort_title, item, number])?;
    }

    t.prepare_cached("delete from item_search where rowid = ?1")?.execute([item])?;
    let names = |list: &[&str]| fold(&list.join(" "));
    let series: Vec<_> = new.series.iter().map(|volume| volume.name.as_str()).collect();
    t.prepare_cached(
        "insert into item_search (rowid, title, subtitle, authors, narrators, series)
         values (?1, ?2, ?3, ?4, ?5, ?6)",
    )?
    .execute(params![
        item,
        fold(title),
        fold(&new.subtitle),
        names(&authors),
        names(&narrators),
        names(&series)
    ])?;
    Ok(())
}

/// Writes what was found in the files, except the fields that a person
/// corrected: those stay as they are.
pub fn write_found(t: &Transaction, item: i64, found: &Metadata) -> Result<()> {
    let edited = edited(t, item)?;
    if edited.is_empty() {
        return write(t, item, found);
    }
    let mut merged = object(found)?;
    for (field, value) in object(&read(t, item)?)? {
        if edited.contains(&field) {
            merged.insert(field, value);
        }
    }
    write(t, item, &serde_json::from_value(Value::Object(merged))?)
}

/// Applies the corrections of a person, and remembers them.
///
/// `changes` holds the fields of `Metadata` to replace. A `null` gives a field
/// back to the scan, which fills it again the next time it reads the files.
pub fn edit(t: &Transaction, item: i64, changes: Map<String, Value>) -> Result<Metadata> {
    let mut edited = edited(t, item)?;
    let mut fields = object(&read(t, item)?)?;
    for (field, value) in changes {
        if !fields.contains_key(&field) {
            return Err(Error::BadRequest("unknown field"));
        }
        edited.remove(&field);
        if value.is_null() {
            // Its files must be read again even though they did not change.
            t.execute("update item set fingerprint = null where id = ?1", [item])?;
        } else {
            edited.insert(field.clone());
            fields.insert(field, value);
        }
    }
    let new = serde_json::from_value(Value::Object(fields))
        .map_err(|_| Error::BadRequest("a field has the wrong type"))?;
    write(t, item, &new)?;
    set_edited(t, item, &edited)?;
    read(t, item)
}

/// The fields that a person corrected. Besides those of `Metadata` it may hold
/// "cover" and "chapters".
pub fn edited(connection: &Connection, item: i64) -> Result<HashSet<String>> {
    let fields = connection
        .prepare_cached("select edited from item_detail where item_id = ?1")?
        .query_row([item], |row| row.get::<_, String>(0))
        .optional()?;
    Ok(parse(fields))
}

pub fn set_edited(t: &Transaction, item: i64, fields: &HashSet<String>) -> Result<()> {
    let mut fields: Vec<_> = fields.iter().collect();
    fields.sort_unstable();
    t.prepare_cached(
        "insert into item_detail (item_id, edited) values (?1, ?2)
         on conflict (item_id) do update set edited = excluded.edited",
    )?
    .execute(params![item, json(&fields)?])?;
    Ok(())
}

/// Forgets the people and the series that no book names any more. Not done by
/// `write`, so that a book read again finds the same ones, with their number.
pub fn clean(t: &Transaction) -> Result<()> {
    t.execute("delete from person where books = 0", [])?;
    t.execute("delete from series where books = 0", [])?;
    Ok(())
}

fn object(metadata: &Metadata) -> Result<Map<String, Value>> {
    match serde_json::to_value(metadata)? {
        Value::Object(fields) => Ok(fields),
        _ => Ok(Map::new()),
    }
}

fn json<T: Serialize>(value: &T) -> Result<String> {
    Ok(serde_json::to_string(value)?)
}

fn parse<T: Default + for<'a> Deserialize<'a>>(text: Option<String>) -> T {
    text.and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default()
}

fn filled(text: &Option<String>) -> Option<&str> {
    text.as_deref().map(str::trim).filter(|text| !text.is_empty())
}

/// Without the empty names and the repeated ones, in the same order.
fn distinct(names: &[String]) -> Vec<&str> {
    let mut seen = HashSet::new();
    let names = names.iter().map(|name| name.trim());
    names.filter(|name| !name.is_empty() && seen.insert(key(name))).collect()
}

/// "Ursula K. Le Guin" sorts at G: by the last word, then by the others.
fn sort_name(name: &str) -> String {
    let folded = fold(name);
    match folded.trim().rsplit_once(char::is_whitespace) {
        // "Le Guin, Ursula" is in order already.
        Some((first, last)) if !folded.contains(',') => format!("{last} {}", first.trim()),
        _ => folded.trim().to_owned(),
    }
}

fn order(number: &str) -> f64 {
    let number = number.replace(',', ".");
    // "1-3" and "4 bis" sort by the number they start with.
    let end = number.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(number.len());
    number[..end].trim_end_matches('.').parse().unwrap_or(NO_NUMBER)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_of_volumes() {
        assert!(order("2") < order("2.5") && order("2,5") < order("10"));
        assert_eq!((order("1-3"), order("4 bis"), order("")), (1.0, 4.0, NO_NUMBER));
        assert_eq!((order("intégrale"), order("1.2.3")), (NO_NUMBER, NO_NUMBER));
    }

    #[test]
    fn people_sort_by_last_name() {
        assert_eq!(sort_name("Émile Zola"), "zola emile");
        assert_eq!(sort_name("Zola, Émile"), "zola, emile");
        assert_eq!(sort_name("Molière"), "moliere");
    }
}
