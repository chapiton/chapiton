#![allow(clippy::unwrap_used)]

mod common;

use std::fmt::Write;

use axum::http::{Method, StatusCode};
use chapiton::{
    browse::{book, lists, names, search},
    metadata::{self, Metadata, Volume},
};
use common::{ADMIN, LISTENER, Server};
use rusqlite::{Transaction, params};
use serde_json::{Value, json};

/// Title, authors, series and number in it.
type Entry<'a> = (&'a str, &'a [&'a str], &'a [(&'a str, &'a str)]);

fn metadata((title, authors, series): &Entry) -> Metadata {
    let series = series
        .iter()
        .map(|&(name, number)| Volume { name: name.to_owned(), number: number.to_owned() });
    Metadata {
        title: (*title).to_owned(),
        authors: authors.iter().map(|&name| name.to_owned()).collect(),
        series: series.collect(),
        ..Metadata::default()
    }
}

/// Adds a book of one hour to library 1.
fn insert(t: &Transaction, id: i64, book: &Metadata) -> chapiton::Result<()> {
    t.execute(
        "insert into item (id, library_id, title, sort_title, added_at, duration_ms)
         values (?1, 1, '', '', 0, 3600000)",
        [id],
    )?;
    metadata::write(t, id, book)
}

/// A server with these books in library 1, numbered from 1. Library 2 is empty.
async fn library(books: &[Entry<'_>]) -> Server {
    let server = Server::start().await;
    let books: Vec<_> = books.iter().map(metadata).collect();
    let filled = server.app.db.write(move |t| {
        t.execute_batch(
            "insert into library (id, name, created_at) values (1, 'Livres', 0), (2, 'Vide', 0)",
        )?;
        for (id, book) in (1..).zip(&books) {
            insert(t, id, book)?;
        }
        Ok(())
    });
    filled.await.unwrap();
    server
}

/// `count` books without anything but a title, for what depends on their number.
async fn many(count: i64) -> Server {
    let server = library(&[]).await;
    let filled = server.app.db.write(move |t| {
        t.execute(
            "with recursive n (id) as (select 1 union all select id + 1 from n where id < ?1)
             insert into item (id, library_id, title, sort_title, added_at)
             select id, 1, 'Livre ' || id, 'livre ' || id, 0 from n",
            [count],
        )?;
        Ok(())
    });
    filled.await.unwrap();
    server
}

async fn run(server: &Server, sql: &'static str) {
    server.app.db.write(move |t| Ok(t.execute_batch(sql)?)).await.unwrap();
}

async fn one(server: &Server, sql: &'static str) -> i64 {
    server.app.db.read(move |c| Ok(c.query_row(sql, [], |row| row.get(0))?)).await.unwrap()
}

/// Sends as the administrator and returns the status.
async fn admin(server: &Server, method: Method, uri: &str, body: Option<Value>) -> StatusCode {
    server.call(&server.admin, method, uri, body).await.0
}

/// Sends as the listener and returns the status.
async fn listener(server: &Server, method: Method, uri: &str, body: Option<Value>) -> StatusCode {
    server.call(&server.listener, method, uri, body).await.0
}

fn encode(text: &str) -> String {
    text.bytes().fold(String::new(), |mut encoded, byte| {
        write!(encoded, "%{byte:02X}").unwrap();
        encoded
    })
}

fn all<'a>(list: &'a Value, field: &str) -> Vec<&'a Value> {
    list.as_array().unwrap().iter().map(|entry| &entry[field]).collect()
}

fn texts<'a>(list: &'a Value, field: &str) -> Vec<&'a str> {
    all(list, field).into_iter().map(|text| text.as_str().unwrap()).collect()
}

/// Reads a whole list by pages of this size.
async fn walk(server: &Server, uri: &str, limit: usize) -> Vec<Value> {
    let (mut items, mut after) = (Vec::new(), String::new());
    loop {
        let (status, page) = server.get(&format!("{uri}?limit={limit}{after}")).await;
        assert_eq!(status, StatusCode::OK, "{uri}{after}: {page}");
        let found = page["items"].as_array().unwrap();
        assert!(found.len() <= limit && items.len() < 1000, "{uri} does not end");
        items.extend(found.iter().cloned());
        match page["next"].as_str() {
            Some(next) => after = format!("&after={}", encode(next)),
            None => return items,
        }
    }
}

const SAGA: &[Entry] = &[
    ("Le Coffre", &["Zoé Dupont"], &[("Saga des vents", "1")]),
    ("Une île", &["Zoé Dupont", "Al Bo"], &[("Saga des vents", "2"), ("Îles", "")]),
    ("Abîmes", &["Zoé Dupont"], &[("Saga des vents", "10")]),
    ("Entre deux", &["Zoé Dupont"], &[("Saga des vents", "2,5")]),
    ("La Nuit", &["Jean Dupont"], &[]),
    ("Dupont dans la nuit", &["Ada Martin"], &[]),
    ("Nuits d’été", &["Ada Martin"], &[]),
    ("Autre chose", &["Léa Nuit"], &[]),
    ("Saga, tome 20", &["Ada Martin"], &[]),
];

#[tokio::test]
async fn the_page_of_a_book() {
    let server = library(SAGA).await;
    run(
        &server,
        "insert into library_folder values (7, 1, '/books');
         update item set folder_id = 7, path = 'Zoé Dupont/Une île' where id = 2;
         insert into file (item_id, position, path, mime, codec, bitrate,
                           size, modified_at, start_ms, duration_ms)
         values (2, 2, 'b', 'audio/mp4', 'aac', 1, 1, 1, 5, 5),
                (2, 1, 'a', 'audio/mpeg', 'mp3', 64, 1, 1, 0, 5);
         insert into chapter values (2, 1000, 'Deux'), (2, 0, 'Un')",
    )
    .await;
    let (status, page) = server.get("/api/v1/items/2").await;
    assert_eq!((status, &page["title"]), (StatusCode::OK, &json!("Une île")));
    assert_eq!(all(&page["authors"], "name"), ["Zoé Dupont", "Al Bo"]);
    assert_eq!((&page["files"], &page["format"]["codec"]), (&json!(2), &json!("mp3")));
    assert_eq!(all(&page["chapters"], "title"), ["Un", "Deux"]);
    let saga = &page["series"][0];
    assert_eq!((&saga["number"], &saga["before"]["id"]), (&json!("2"), &json!(1)));
    assert_eq!((&saga["after"]["id"], &saga["after"]["number"]), (&json!(4), &json!("2,5")));
    // Alone in its other series.
    let islands = &page["series"][1];
    assert_eq!((&islands["before"], &islands["after"]), (&Value::Null, &Value::Null));

    // The links lead where they say.
    let author = page["authors"][0]["id"].as_i64().unwrap();
    let (_, person) = server.get(&format!("/api/v1/people/{author}")).await;
    assert_eq!((&person["name"], &person["books"]), (&json!("Zoé Dupont"), &json!(4)));

    assert_eq!((page.get("path"), page.get("edited")), (None, None), "not for a listener");
    let (_, page) = server.call(&server.admin, Method::GET, "/api/v1/items/2", None).await;
    assert_eq!((&page["path"], &page["edited"]), (&json!("/books/Zoé Dupont/Une île"), &json!([])));

    assert_eq!(server.get("/api/v1/items/99").await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn an_administrator_corrects_a_book() {
    let server = library(SAGA).await;
    let uri = "/api/v1/items/3";
    let change =
        json!({ "authors": ["Seule Autrice"], "series": [{ "name": "Autre", "number": "3" }] });
    // At the same address as the page of the book, which a listener may read.
    for method in [Method::PATCH, Method::DELETE] {
        assert_eq!(
            listener(&server, method, uri, Some(change.clone())).await,
            StatusCode::FORBIDDEN
        );
    }
    let (status, page) = server.call(&server.admin, Method::PATCH, uri, Some(change)).await;
    assert_eq!((status, &page["edited"]), (StatusCode::OK, &json!(["authors", "series"])));
    assert_eq!(page["author"], "Seule Autrice");
    let (_, found) = server.get("/api/v1/search?q=seule").await;
    assert_eq!(all(&found["books"], "title"), ["Abîmes"]);

    // The people that no book names any more are gone.
    admin(&server, Method::PATCH, uri, Some(json!({ "authors": [] }))).await;
    assert_eq!(one(&server, "select count(*) from person where key = 'seule autrice'").await, 0);

    let many = vec!["x"; 101];
    for wrong in [
        json!({ "title": "x".repeat(301) }),
        json!({ "title": "" }),
        json!({ "description": "x".repeat(20_001) }),
        json!({ "authors": ["ok", "x".repeat(301)] }),
        json!({ "genres": many }),
        json!({ "series": [{ "name": "x".repeat(301) }] }),
        json!({ "asin": "x".repeat(41) }),
        json!({ "year": 123_456 }),
        json!({ "year": 19.5 }),
        json!({ "chapters": [] }),
        json!({ "path": "/etc" }),
    ] {
        let status = admin(&server, Method::PATCH, uri, Some(wrong.clone())).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{wrong:.60}");
    }
    let huge = json!({ "description": "x".repeat(600_000) });
    assert_eq!(admin(&server, Method::PATCH, uri, Some(huge)).await, StatusCode::PAYLOAD_TOO_LARGE);
    let nothing =
        admin(&server, Method::PATCH, "/api/v1/items/99", Some(json!({ "year": 1 }))).await;
    assert_eq!(nothing, StatusCode::NOT_FOUND);
    assert_eq!(server.get(uri).await.1["title"], "Abîmes");
}

#[tokio::test]
async fn an_administrator_corrects_the_chapters() {
    let server = library(SAGA).await;
    let uri = "/api/v1/items/1/chapters";
    let put = async |chapters: Value| admin(&server, Method::PUT, uri, Some(chapters)).await;
    let chapter = |start: i64| json!({ "start_ms": start, "title": " Un " });
    let good = json!([chapter(1000), chapter(0)]);
    assert_eq!(put(good).await, StatusCode::NO_CONTENT);

    let many: Vec<_> = (0..2001).map(chapter).collect();
    for wrong in [
        json!([]),
        json!([chapter(5)]),
        json!([chapter(-1), chapter(0)]),
        json!([chapter(0), chapter(9), chapter(9)]),
        json!([chapter(0), chapter(3_600_000)]),
        json!([{ "start_ms": 0, "title": "x".repeat(201) }]),
        json!(many),
    ] {
        assert_eq!(put(wrong.clone()).await, StatusCode::BAD_REQUEST, "{wrong:.60}");
    }
    let page = async || server.call(&server.admin, Method::GET, "/api/v1/items/1", None).await.1;
    let now = page().await;
    // The refused ones changed nothing.
    assert_eq!(
        now["chapters"],
        json!([{ "start_ms": 0, "title": "Un" }, { "start_ms": 1000, "title": "Un" }])
    );
    assert_eq!(now["edited"], json!(["chapters"]));

    // A correction of something else does not forget that one.
    admin(&server, Method::PATCH, "/api/v1/items/1", Some(json!({ "year": 1999 }))).await;
    assert_eq!(page().await["edited"], json!(["chapters", "year"]));

    run(&server, "update item set fingerprint = x'00'").await;
    assert_eq!(admin(&server, Method::DELETE, uri, None).await, StatusCode::NO_CONTENT);
    assert_eq!(page().await["edited"], json!(["year"]));
    let to_read = "select count(*) from item where fingerprint is null";
    assert_eq!(one(&server, to_read).await, 1, "the scan must read this book again");

    let elsewhere = "/api/v1/items/99/chapters";
    let none = admin(&server, Method::PUT, elsewhere, Some(json!([chapter(0)]))).await;
    assert_eq!(none, StatusCode::NOT_FOUND);
    assert_eq!(admin(&server, Method::DELETE, elsewhere, None).await, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_book_is_only_removed_when_nothing_is_lost_by_mistake() {
    let server = library(SAGA).await;
    let uri = "/api/v1/items/5";
    assert_eq!(admin(&server, Method::DELETE, uri, None).await, StatusCode::CONFLICT);
    run(
        &server,
        "update item set missing_at = 1 where id = 5;
         insert into list (id, user_id, name, created_at, updated_at) values (1, 2, 'Le soir', 0, 0)",
    )
    .await;
    // Each of these is enough, and one of another book is nothing.
    for (add, remove) in [
        (
            "insert into progress (user_id, item_id, position_ms, listened_at, started_at)
                 values (2, 5, 1, 1, 1), (2, 4, 1, 1, 1)",
            "delete from progress where item_id = 5",
        ),
        (
            "insert into listening (user_id, item_id, started_at, updated_at, from_ms, to_ms)
                 values (2, 5, 1, 1, 1, 1), (2, 4, 1, 1, 1, 1)",
            "delete from listening where item_id = 5",
        ),
        (
            "insert into bookmark (user_id, item_id, position_ms, created_at)
                 values (2, 5, 1, 1), (2, 4, 1, 1)",
            "delete from bookmark where item_id = 5",
        ),
        (
            "insert into list_item (list_id, item_id, position) values (1, 5, 1), (1, 4, 2)",
            "delete from list_item where item_id = 5",
        ),
    ] {
        run(&server, add).await;
        let (status, refused) = server.call(&server.admin, Method::DELETE, uri, None).await;
        assert_eq!(status, StatusCode::CONFLICT, "{add}: {refused}");
        assert!(refused["error"].as_str().unwrap().starts_with("people would lose"), "{refused}");
        run(&server, remove).await;
    }
    run(&server, "insert into list_item (list_id, item_id, position) values (1, 5, 3)").await;
    let sure = format!("{uri}?lose_positions=true");
    assert_eq!(admin(&server, Method::DELETE, &sure, None).await, StatusCode::NO_CONTENT);
    assert_eq!(admin(&server, Method::DELETE, &sure, None).await, StatusCode::NOT_FOUND);
    // One that nobody ever opened needs no such word.
    run(&server, "update item set missing_at = 1 where id = 6").await;
    let removed = admin(&server, Method::DELETE, "/api/v1/items/6", None).await;
    assert_eq!(removed, StatusCode::NO_CONTENT);
    assert_eq!(one(&server, "select count(*) from person where name = 'Jean Dupont'").await, 0);
    let (_, found) = server.get("/api/v1/search?q=nuit").await;
    assert!(!all(&found["books"], "id").contains(&&json!(5)));
}

#[tokio::test]
async fn searching() {
    let server = library(SAGA).await;
    let find = async |typed: &str| {
        let (status, found) = server.get(&format!("/api/v1/search?q={}", encode(typed))).await;
        assert_eq!(status, StatusCode::OK, "{typed}");
        found
    };
    for (typed, titles) in [
        // The titles that start with it, the other titles, then the authors.
        ("nuit", &["La Nuit", "Nuits d’été", "Dupont dans la nuit", "Autre chose"][..]),
        ("NUIT léa", &["Autre chose"]),
        ("dupont nuit", &["Dupont dans la nuit", "La Nuit"]),
        ("nuit dupont", &["Dupont dans la nuit", "La Nuit"]),
        ("l'été nuits d", &[]),
        ("d'été", &["Nuits d’été"]),
        ("abim", &["Abîmes"]),
        // Only the last word may be unfinished.
        ("dupon nuit", &[]),
        // A series, in the order of its volumes.
        ("vents", &["Le Coffre", "Une île", "Entre deux", "Abîmes"]),
        // The number of a volume, whatever else has this number.
        ("saga 2", &["Une île", "Saga, tome 20"]),
        ("2 saga", &["Une île"]),
        ("saga 02", &["Une île"]),
        ("saga #2", &["Une île", "Saga, tome 20"]),
        ("saga 2.5", &["Entre deux"]),
        ("saga 10 dupont", &["Abîmes"]),
        ("saga des vents 3", &[]),
    ] {
        let found = find(typed).await;
        assert_eq!(found["exact"], !titles.is_empty(), "{typed}");
        if !titles.is_empty() {
            assert_eq!(texts(&found["books"], "title"), titles, "{typed}");
        }
    }
    let found = find("dup").await;
    assert_eq!(all(&found["people"], "name"), ["Zoé Dupont", "Jean Dupont"], "most books first");
    let found = find("saga 2").await;
    assert_eq!(all(&found["series"], "name"), ["Saga des vents"]);
    assert_eq!(all(&found["series"][0]["covers"], "id"), [1, 2, 4], "its first books");

    let (_, found) = server.get("/api/v1/search?q=nuit&limit=2").await;
    assert_eq!(all(&found["books"], "title"), ["La Nuit", "Nuits d’été"]);
    let (_, found) = server.get("/api/v1/search?q=nuit&library=2").await;
    assert_eq!(found, json!({ "exact": false, "books": [], "people": [], "series": [] }));
}

#[tokio::test]
async fn a_search_forgives_a_mistake() {
    let server = library(SAGA).await;
    for (typed, title) in [
        ("cofre", "Le Coffre"),
        ("coffer", "Le Coffre"),
        ("coffrre", "Le Coffre"),
        ("jean dupomt", "La Nuit"),
        // No title says "tome 2" for this series.
        ("vents tome 2", "Une île"),
        ("coffre introuvable", "Le Coffre"),
    ] {
        let (_, found) = server.get(&format!("/api/v1/search?q={}", encode(typed))).await;
        assert_eq!(
            (&found["exact"], &found["books"][0]["title"]),
            (&json!(false), &json!(title)),
            "{typed}"
        );
    }
    let (_, found) = server.get("/api/v1/search?q=dupomt").await;
    assert_eq!(all(&found["people"], "name"), ["Zoé Dupont", "Jean Dupont"]);
    // "La Nuit" has one of the words, but that says nothing.
    for typed in ["introuvable", "introuvable%20la"] {
        let (_, found) = server.get(&format!("/api/v1/search?q={typed}")).await;
        assert_eq!(found["books"], json!([]), "{typed}");
    }
}

#[tokio::test]
async fn nothing_that_a_person_types_is_an_error() {
    let server = library(SAGA).await;
    let short = [
        "", " ", "\"", "\"\"\"", "*", "nuit*", "*nuit", "-nuit", "a-b", "NEAR", "a OR", "OR", "l'",
        "'", "';--", "{title}", "^nuit", "(", ")", "a + b", "\\", "%", "_", "\0", "a\0b", "?!…",
        "🎧", "🅰", "½", "ﷺ", "1e9", "nan", "inf 2", "2", ".", "2.", "2.5.1", ",", "\u{301}",
        "\u{200b}", "日本", "[\"a\"]",
    ];
    let long = [
        "NEAR(a b)".to_owned(),
        "AND NOT nuit".to_owned(),
        "title:nuit OR 1".to_owned(),
        "é".repeat(10_000),
        "a ".repeat(5_000),
        "\"*(".repeat(3_000),
    ];
    for typed in short.iter().copied().chain(long.iter().map(String::as_str)) {
        for query in [encode(typed), format!("{}&library=1", encode(&format!("saga {typed}")))] {
            let (status, found) = server.get(&format!("/api/v1/search?q={query}")).await;
            assert_eq!(status, StatusCode::OK, "{typed:.20}");
            assert!(found["books"].is_array(), "{typed:.20}");
        }
    }
    assert_eq!(server.get("/api/v1/search").await.0, StatusCode::OK);
    assert_eq!(server.get("/api/v1/search?q=%FF%FE").await.0, StatusCode::OK);
    // A book without a number does not have the number that sorts it last.
    let (_, found) = server.get("/api/v1/search?q=dupont%201000000000").await;
    assert_eq!(found["exact"], false);
}

#[tokio::test]
async fn every_list_has_pages_that_return_everything_once_and_in_order() {
    let server = library(&[]).await;
    let filled = server.app.db.write(|t| {
        for id in 1..=23 {
            // Many of them have the same title, the same number, or no number.
            let (title, cycle) = (format!("Livre {}: a", id % 5), format!("Cycle: {id}"));
            let number = if id % 4 == 0 { String::new() } else { format!("{}.5", id % 6) };
            let mut book = metadata(&(&title, &["Commun"], &[("Longue", &number), (&cycle, "")]));
            book.narrators = vec![format!("Prénom: Nom{}", id % 9)];
            insert(t, id, &book)?;
        }
        t.execute_batch(
            "insert into list (id, user_id, name, shared, created_at, updated_at) values
                 (1, 2, 'Même: nom', 0, 0, 0), (2, 1, 'Même: nom', 1, 0, 0),
                 (3, 1, 'Privée', 0, 0, 0), (4, 2, 'À moi', 1, 0, 0),
                 (5, 2, 'Même: nom', 0, 0, 0), (6, 1, 'Autre', 1, 0, 0);
             insert into list_item select 1, -5 * id, id from item",
        )?;
        Ok(())
    });
    filled.await.unwrap();
    let series = one(&server, "select id from series where key = 'longue'").await;
    let author = one(&server, "select id from person where key = 'commun'").await;
    let volumes = format!("/api/v1/series/{series}/items");
    for (uri, count) in [
        ("/api/v1/libraries/1/items", 23),
        ("/api/v1/libraries/1/series", 24),
        ("/api/v1/libraries/1/authors", 1),
        ("/api/v1/libraries/1/narrators", 9),
        (&volumes, 23),
        (&format!("/api/v1/people/{author}/items"), 23),
        ("/api/v1/lists", 5),
        ("/api/v1/lists/1/items", 23),
    ] {
        let whole = walk(&server, uri, 200).await;
        assert_eq!(whole.len(), count, "{uri}");
        for limit in [1, 4, count] {
            assert_eq!(walk(&server, uri, limit).await, whole, "{uri} by {limit}");
        }
        let wrong = server.get(&format!("{uri}?after=nope")).await.0;
        assert_eq!(wrong, StatusCode::BAD_REQUEST, "{uri}");
    }
    let wrong = server.get(&format!("{volumes}?after=1:NaN:a")).await.0;
    assert_eq!(wrong, StatusCode::BAD_REQUEST);

    let whole = async |uri: &str| Value::Array(walk(&server, uri, 5).await);
    let cycles: Vec<_> = (1..=23).map(|n| format!("Cycle: {n}")).collect();
    assert_eq!(texts(&whole("/api/v1/libraries/1/series").await, "name")[..23], cycles);
    assert!(texts(&whole("/api/v1/libraries/1/narrators").await, "name").is_sorted());
    assert!(texts(&whole("/api/v1/libraries/1/items").await, "title").is_sorted());
    let numbers = whole(&volumes).await;
    let numbers = texts(&numbers, "number");
    assert!(numbers[..18].is_sorted() && !numbers[0].is_empty(), "{numbers:?}");
    assert!(numbers[18..].iter().all(|number| number.is_empty()), "no number comes last");
    assert!(!texts(&whole("/api/v1/lists").await, "name").contains(&"Privée"));

    for uri in [
        "libraries/9/series",
        "libraries/9/authors",
        "series/99",
        "series/99/items",
        "people/99",
        "people/99/items",
        "lists/99/items",
    ] {
        let status = server.get(&format!("/api/v1/{uri}")).await.0;
        assert_eq!(status, StatusCode::NOT_FOUND, "{uri}");
    }
}

#[tokio::test]
async fn a_list_starts_at_a_letter() {
    let server = library(SAGA).await;
    let first = async |uri: &str| {
        server.get(&format!("/api/v1/libraries/1/{uri}")).await.1["items"][0].clone()
    };
    // "La Nuit" is at N, "Une île" at I.
    assert_eq!(first("items?from=N").await["title"], "La Nuit");
    assert_eq!(first("items?from=%C3%8E").await["title"], "Une île");
    assert_eq!(first("items?from=f").await["title"], "Une île");
    assert_eq!(first("items?from=z").await, Value::Null);
    assert_eq!(first("authors?from=m").await["name"], "Ada Martin");
    assert_eq!(first("series?from=j").await["name"], "Saga des vents");
    let (_, page) = server.get("/api/v1/libraries/1/items?from=n&limit=1").await;
    let next = encode(page["next"].as_str().unwrap());
    assert_eq!(first(&format!("items?from=n&limit=1&after={next}")).await["title"], "Nuits d’été");
    let wrong = server.get("/api/v1/libraries/1/items?from=n&sort=added").await;
    assert_eq!(wrong.0, StatusCode::BAD_REQUEST);
}

/// A list that reads or sorts a whole table is slow in any language.
#[tokio::test]
async fn every_list_only_walks_its_index() {
    let server = library(SAGA).await;
    let item = "SEARCH item USING INTEGER PRIMARY KEY";
    let word = "SCAN item_search VIRTUAL TABLE";
    let own = "SEARCH list USING INDEX list_by_user (user_id=? AND name>?)";
    let shared = "SEARCH list USING INDEX list_shared (name>?)";
    let owner = "SEARCH user USING INTEGER PRIMARY KEY";
    let sort = "USE TEMP B-TREE FOR";
    let volume = "SEARCH item_series USING COVERING INDEX item_series_by_item (item_id=?)";
    for (sql, expected) in [
        (
            names::SERIES,
            &["SEARCH series USING INDEX series_by_name (library_id=? AND sort_name>?)"][..],
        ),
        (
            names::PEOPLE,
            &["SEARCH person USING INDEX person_by_name (library_id=? AND role=? AND sort_name>?)"],
        ),
        (names::FIRST_COVERS, &["SEARCH item_series USING PRIMARY KEY (series_id=?)", item]),
        (
            names::BOOKS_OF_SERIES,
            &["SEARCH item_series USING PRIMARY KEY (series_id=? AND (number", item],
        ),
        (
            names::BOOKS_OF_PERSON,
            &["SEARCH item_person USING PRIMARY KEY (person_id=? AND (sort_title", item],
        ),
        (book::BEFORE, &["SEARCH item_series USING PRIMARY KEY (series_id=? AND (number", item]),
        (book::AFTER, &["SEARCH item_series USING PRIMARY KEY (series_id=? AND (number", item]),
        (
            lists::ALL,
            &["MERGE", "LEFT", own, "CORRELATED", owner, "RIGHT", shared, "CORRELATED", owner],
        ),
        (lists::BOOKS, &["SEARCH list_item USING PRIMARY KEY (list_id=? AND position>?)", item]),
        (lists::LAST, &["SEARCH list_item USING PRIMARY KEY (list_id=?)"]),
        (lists::JUST_BEFORE, &["SEARCH list_item USING PRIMARY KEY (list_id=? AND position<?)"]),
        // The index gives the books that match, and only those are read and sorted.
        (search::BY_TITLE, &[word, item, sort]),
        (search::BY_VOLUME, &[word, item, volume, sort]),
        (search::BY_RANK, &[word, item, "CORRELATED", volume, sort]),
    ] {
        let read = server.app.db.read(move |c| {
            let mut statement = c.prepare(&format!("explain query plan {sql}"))?;
            let (mut rows, mut plan) = (statement.raw_query(), Vec::new());
            while let Some(row) = rows.next()? {
                plan.push(row.get::<_, String>(3)?);
            }
            Ok(plan)
        });
        let plan = read.await.unwrap();
        let same = plan.len() == expected.len()
            && plan.iter().zip(expected).all(|(step, expected)| step.starts_with(expected));
        assert!(same, "{sql}\n{plan:#?}");
    }
}

#[tokio::test]
async fn a_private_list_does_not_exist_for_others() {
    let server = library(SAGA).await;
    let new = json!({ "name": " Pour l’été " });
    let (status, list) =
        server.call(&server.listener, Method::POST, "/api/v1/lists", Some(new)).await;
    assert_eq!(
        (status, &list["name"], &list["owner"]),
        (StatusCode::CREATED, &json!("Pour l’été"), &json!("listener"))
    );
    let uri = format!("/api/v1/lists/{}", list["id"]);
    let items = format!("{uri}/items");
    let book = format!("{items}/1");
    assert_eq!(
        listener(&server, Method::POST, &items, Some(json!({ "item": 1 }))).await,
        StatusCode::CREATED
    );

    let attempts = [
        (Method::PATCH, &uri, Some(json!({ "name": "x" }))),
        (Method::DELETE, &uri, None),
        (Method::POST, &items, Some(json!({ "item": 2 }))),
        (Method::DELETE, &book, None),
        (Method::PATCH, &book, Some(json!({ "before": null }))),
    ];
    // Not even for an administrator.
    for (method, uri, body) in
        attempts.iter().cloned().chain([(Method::GET, &uri, None), (Method::GET, &items, None)])
    {
        assert_eq!(
            admin(&server, method.clone(), uri, body).await,
            StatusCode::NOT_FOUND,
            "{method} {uri}"
        );
    }
    let share = json!({ "shared": true });
    let (_, list) = server.call(&server.listener, Method::PATCH, &uri, Some(share)).await;
    assert_eq!(
        (&list["shared"], &list["name"], &list["books"]),
        (&json!(true), &json!("Pour l’été"), &json!(1))
    );
    // Now everyone reads it, and only its owner changes it.
    let (status, list) = server.call(&server.admin, Method::GET, &uri, None).await;
    assert_eq!(
        (status, &list["mine"], &list["owner"]),
        (StatusCode::OK, &json!(false), &json!("listener"))
    );
    assert_eq!(admin(&server, Method::GET, &items, None).await, StatusCode::OK);
    for (method, uri, body) in attempts {
        assert_eq!(
            admin(&server, method.clone(), uri, body).await,
            StatusCode::FORBIDDEN,
            "{method} {uri}"
        );
    }
    assert_eq!(listener(&server, Method::DELETE, &uri, None).await, StatusCode::NO_CONTENT);
    assert_eq!(one(&server, "select count(*) from list_item").await, 0);
}

#[tokio::test]
async fn adding_a_book_to_a_long_list_touches_a_few_rows() {
    let server = many(5001).await;
    run(
        &server,
        "insert into list (id, user_id, name, created_at, updated_at) values (1, 2, 'Longue', 0, 0);
         insert into list_item select 1, id * 1000, id from item where id < 5000",
    )
    .await;
    let written = async || server.app.db.write(|t| Ok(t.total_changes())).await.unwrap();
    let uri = "/api/v1/lists/1/items";
    let add =
        async |item: i64| listener(&server, Method::POST, uri, Some(json!({ "item": item }))).await;

    let before = written().await;
    assert_eq!(add(5000).await, StatusCode::CREATED);
    let after = written().await;
    assert!(after - before <= 3, "{} rows written", after - before);

    // Twice is not an error, even in a full list, and changes nothing.
    assert_eq!(add(5000).await, StatusCode::NO_CONTENT);
    assert_eq!(written().await, after);
    assert_eq!(add(5001).await, StatusCode::CONFLICT, "5000 books at most");
    assert_eq!(add(9999).await, StatusCode::NOT_FOUND);
    let (_, list) = server.get("/api/v1/lists/1").await;
    assert_eq!(list["books"], 5000);
    let (_, page) = server.get(&format!("{uri}?limit=4000000000")).await;
    assert_eq!(page["items"].as_array().unwrap().len(), 200, "never the whole list");
    let (_, last) = server.get(&format!("{uri}?after=4999000")).await;
    assert_eq!(all(&last["items"], "id"), [5000]);

    // The book moves to the top, and nothing else does.
    let moved = format!("{uri}/5000");
    let status = listener(&server, Method::PATCH, &moved, Some(json!({ "before": 1 }))).await;
    assert_eq!((status, written().await - after), (StatusCode::NO_CONTENT, 2));
    let (_, first) = server.get(&format!("{uri}?limit=2")).await;
    assert_eq!(all(&first["items"], "id"), [5000, 1]);
}

#[tokio::test]
async fn books_move_in_a_list() {
    let server = many(6).await;
    listener(&server, Method::POST, "/api/v1/lists", Some(json!({ "name": "À écouter" }))).await;
    let uri = "/api/v1/lists/1/items";
    let mut expected: Vec<i64> = (1..=5).collect();
    for item in &expected {
        listener(&server, Method::POST, uri, Some(json!({ "item": item }))).await;
    }
    let place = async |item: i64, before: Option<i64>| {
        listener(
            &server,
            Method::PATCH,
            &format!("{uri}/{item}"),
            Some(json!({ "before": before })),
        )
        .await
    };
    // Many times to the same place, until there is no room left between two
    // books, then everywhere.
    let same_place = (0..60).map(|n| ([1, 2][n % 2], Some(5)));
    let everywhere = (0..60).map(|n: i64| (n * 7 % 5 + 1, (n % 4 > 0).then_some(n * 3 % 5 + 1)));
    for (item, before) in same_place.chain(everywhere) {
        assert_eq!(place(item, before).await, StatusCode::NO_CONTENT);
        if before != Some(item) {
            expected.retain(|other| *other != item);
            let to = expected.iter().position(|other| Some(*other) == before);
            expected.insert(to.unwrap_or(expected.len()), item);
        }
        let (_, page) = server.get(uri).await;
        assert_eq!(all(&page["items"], "id"), expected, "{item} before {before:?}");
    }
    assert_eq!(place(6, None).await, StatusCode::NOT_FOUND);
    assert_eq!(place(1, Some(6)).await, StatusCode::BAD_REQUEST);
    let typing_mistake =
        listener(&server, Method::PATCH, &format!("{uri}/1"), Some(json!({ "after": 2 }))).await;
    assert!(typing_mistake.is_client_error());

    assert_eq!(
        listener(&server, Method::DELETE, &format!("{uri}/3"), None).await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        listener(&server, Method::DELETE, &format!("{uri}/3"), None).await,
        StatusCode::NOT_FOUND
    );
    // A book that leaves the library leaves the lists.
    run(&server, "delete from item where id = 4").await;
    assert_eq!(server.get("/api/v1/lists/1").await.1["books"], 3);
}

#[tokio::test]
async fn lists_have_limits() {
    let server = library(&[]).await;
    let create = async |token: &str, body: Value| {
        server.call(token, Method::POST, "/api/v1/lists", Some(body)).await.0
    };
    for name in ["", "  ", &"x".repeat(101)] {
        let status = create(&server.listener, json!({ "name": name })).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
    let huge = create(&server.listener, json!({ "name": "x".repeat(20_000) })).await;
    assert_eq!(huge, StatusCode::PAYLOAD_TOO_LARGE);
    let filled = server.app.db.write(|t| {
        let sql = "insert into list (user_id, name, created_at, updated_at) values (?1, 'L', 0, 0)";
        for _ in 0..199 {
            t.execute(sql, params![LISTENER])?;
        }
        Ok(())
    });
    filled.await.unwrap();
    // The last place, asked for twice at once.
    let twice = tokio::join!(
        create(&server.listener, json!({ "name": "a" })),
        create(&server.listener, json!({ "name": "b" }))
    );
    assert!(matches!(
        twice,
        (StatusCode::CREATED, StatusCode::CONFLICT) | (StatusCode::CONFLICT, StatusCode::CREATED)
    ));
    // Each person has their own 200.
    assert_eq!(
        create(&server.admin, json!({ "name": "a", "shared": true })).await,
        StatusCode::CREATED
    );
    assert_eq!(one(&server, "select user_id from list order by id desc limit 1").await, ADMIN);
}
