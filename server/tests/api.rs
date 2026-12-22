#![allow(clippy::unwrap_used)]

use std::{collections::HashSet, path::Path};

use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use chapiton::{
    Error,
    catalog::{self, Sort},
    db::Db,
    http,
};
use http_body_util::BodyExt;
use rusqlite::{Connection, params};
use serde_json::Value;
use tempfile::TempDir;
use tower::ServiceExt;

fn open(dir: &TempDir) -> Db {
    Db::open(&dir.path().join("test.db")).unwrap().0
}

/// 95 items in library 1, many with the same title, and one in library 2.
async fn seed(db: &Db) {
    db.write(|t| {
        t.execute_batch("insert into library values (1, 'Livres', 0), (2, 'Autres', 0)")?;
        let mut insert = t.prepare("insert into item (id, library_id, title, sort_title, added_at) values (?1, ?2, ?3, ?3, ?1 % 4)")?;
        for id in 1..=95 {
            insert.execute(params![id, 1, format!("tome : {}", id % 7)])?;
        }
        insert.execute(params![96, 2, "ailleurs"])?;
        Ok(())
    })
    .await
    .unwrap();
}

async fn get(db: &Db, uri: &str) -> (StatusCode, Value) {
    get_from(db, "127.0.0.1:7733", uri).await
}

async fn get_from(db: &Db, host: &str, uri: &str) -> (StatusCode, Value) {
    let request = Request::get(uri).header("host", host).body(Body::empty()).unwrap();
    let router = http::router(db.clone(), vec!["books.example.org".to_owned()]);
    let response = router.oneshot(request).await.unwrap();
    let status = response.status();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
}

#[tokio::test]
async fn paging_returns_every_item_once_and_in_order() {
    let dir = TempDir::new().unwrap();
    let db = open(&dir);
    seed(&db).await;
    // 19 divides 95: the last page is full and must still say it is the last.
    for (sort, limit) in
        [Sort::Title, Sort::Added].into_iter().flat_map(|s| [1, 10, 19, 95, 200].map(|l| (s, l)))
    {
        let (mut seen, mut items, mut after) = (HashSet::new(), Vec::new(), None::<String>);
        loop {
            let cursor = after.take();
            let page = db
                .read(move |c| catalog::page(c, 1, sort, cursor.as_deref(), limit))
                .await
                .unwrap();
            assert!(!page.items.is_empty(), "empty page, {sort:?} by {limit}");
            for item in page.items {
                assert!(seen.insert(item.id), "item {} came twice", item.id);
                items.push(item);
            }
            match page.next {
                Some(next) => after = Some(next),
                None => break,
            }
        }
        assert_eq!(seen.len(), 95);
        match sort {
            Sort::Title => assert!(items.is_sorted_by_key(|item| (item.title.clone(), item.id))),
            // The seed gives the date `id % 4`.
            Sort::Added => assert!(items.is_sorted_by(|a, b| (a.id % 4, a.id) > (b.id % 4, b.id))),
        }
    }
}

#[tokio::test]
async fn api_answers_and_refuses_as_documented() {
    let dir = TempDir::new().unwrap();
    let db = open(&dir);
    seed(&db).await;

    let (status, libraries) = get(&db, "/api/v1/libraries").await;
    assert_eq!((status, libraries[1]["items"].as_i64()), (StatusCode::OK, Some(95)));

    let (_, first) = get(&db, "/api/v1/libraries/1/items?limit=5").await;
    assert_eq!(first["items"].as_array().unwrap().len(), 5);
    let next = first["next"].as_str().unwrap().replace(' ', "%20");
    let (status, second) =
        get(&db, &format!("/api/v1/libraries/1/items?limit=5&after={next}")).await;
    assert_eq!(status, StatusCode::OK);
    assert_ne!(first["items"][0], second["items"][0]);

    let (_, all) = get(&db, "/api/v1/libraries/1/items?limit=4000000000").await;
    assert_eq!(all["items"].as_array().unwrap().len(), 95);

    assert_eq!(get(&db, "/healthcheck").await.0, StatusCode::OK);
    assert_eq!(get(&db, "/api/v1/libraries/1/items?after=nope").await.0, StatusCode::BAD_REQUEST);
    assert_eq!(get(&db, "/api/v1/libraries/9/items").await.0, StatusCode::NOT_FOUND);

    let (_, added) = get(&db, "/api/v1/libraries/1/items?sort=added&limit=1").await;
    assert_eq!(added["items"][0]["id"], 95);
    // A cursor by title does not fit a list by date.
    for query in ["sort=added&after=1:tome", "sort=size"] {
        let uri = format!("/api/v1/libraries/1/items?{query}");
        assert_eq!(get(&db, &uri).await.0, StatusCode::BAD_REQUEST, "{query}");
    }
    // Neither a wrong API path nor a missing file may answer with the web page.
    for path in ["/api", "/api/", "/api/v1/nothing"] {
        assert_eq!(get(&db, path).await.0, StatusCode::NOT_FOUND, "{path}");
    }
    assert_eq!(get(&db, "/_app/immutable/gone.js").await.0, StatusCode::NOT_FOUND);
    assert_eq!(get(&db, "/missing.png").await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn only_declared_names_reach_the_data() {
    let dir = TempDir::new().unwrap();
    let db = open(&dir);
    let api = "/api/v1/libraries";
    for host in ["localhost:7733", "192.0.2.7", "[::1]:7733", "Books.Example.org"] {
        assert_eq!(get_from(&db, host, api).await.0, StatusCode::OK, "{host}");
    }
    for host in ["evil.example:7733", "books.example.org.evil.example", "127.0.0.1.evil.example"] {
        assert_eq!(get_from(&db, host, api).await.0, StatusCode::FORBIDDEN, "{host}");
        assert_eq!(get_from(&db, host, "/").await.0, StatusCode::FORBIDDEN, "{host}");
    }
    assert_eq!(get_from(&db, "chapiton:7733", "/healthcheck").await.0, StatusCode::OK);
}

/// A list that reads or sorts the whole table is slow in any language.
#[tokio::test]
async fn listing_a_library_only_walks_its_index() {
    let dir = TempDir::new().unwrap();
    let db = open(&dir);
    seed(&db).await;
    for (sort, index) in [(Sort::Title, "item_by_title"), (Sort::Added, "item_by_added")] {
        let plan: Vec<String> = db
            .read(move |c| {
                let mut statement = c.prepare(&format!("explain query plan {}", sort.sql()))?;
                let rows = statement.query_map(params![1, 0, 0, 50], |row| row.get(3))?;
                Ok(rows.collect::<rusqlite::Result<_>>()?)
            })
            .await
            .unwrap();
        assert_eq!(plan.len(), 1, "{plan:?}");
        assert!(plan[0].starts_with(&format!("SEARCH item USING INDEX {index} ")), "{plan:?}");
    }
}

#[tokio::test]
async fn a_failed_write_changes_nothing_and_stops_nothing() {
    let dir = TempDir::new().unwrap();
    let db = open(&dir);
    let insert = "insert into library values (1, 'a', 0)";
    let refused: Result<(), _> = db
        .write(move |t| {
            t.execute(insert, [])?;
            Err(Error::BadRequest("no"))
        })
        .await;
    assert!(matches!(refused, Err(Error::BadRequest("no"))));
    let panicked: Result<(), _> = db
        .write(move |t| {
            t.execute(insert, [])?;
            panic!("expected by this test")
        })
        .await;
    assert!(matches!(panicked, Err(Error::Interrupted)));
    // The same key is free again, so both were rolled back.
    assert_eq!(db.write(move |t| Ok(t.execute(insert, [])?)).await.unwrap(), 1);
}

#[tokio::test]
async fn readers_survive_panics() {
    let dir = TempDir::new().unwrap();
    let db = open(&dir);
    for _ in 0..20 {
        let result: Result<(), _> = db.read(|_| panic!("expected by this test")).await;
        assert!(matches!(result, Err(Error::Interrupted)));
    }
    assert_eq!(get(&db, "/healthcheck").await.0, StatusCode::OK);
}

#[tokio::test]
async fn reopening_keeps_the_data_and_a_newer_database_is_refused() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("test.db");
    let (db, writer) = Db::open(&path).unwrap();
    seed(&db).await;
    drop(db);
    writer.join().unwrap();
    assert_eq!(count(&path), 96);
    drop(Db::open(&path).unwrap());
    assert_eq!(count(&path), 96);

    Connection::open(&path).unwrap().pragma_update(None, "user_version", 999).unwrap();
    assert!(matches!(Db::open(&path), Err(Error::NewerDatabase { found: 999, .. })));
}

fn count(path: &Path) -> i64 {
    Connection::open(path)
        .unwrap()
        .query_row("select count(*) from item", [], |r| r.get(0))
        .unwrap()
}
