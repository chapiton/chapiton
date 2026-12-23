#![allow(clippy::unwrap_used)]

mod common;

use std::{
    collections::HashSet,
    fs,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicI64, Ordering},
    },
    time::Duration,
};

use axum::http::{Method, StatusCode};
use chapiton::{
    Error,
    catalog::{self, Sort},
    db::Db,
};
use common::{NUMBERED, Server, one_of_each};
use rusqlite::{Connection, OptionalExtension, params};
use tempfile::TempDir;
use tokio::time::timeout;

/// 95 items in library 1, many with the same title, and one in library 2.
async fn seed(db: &Db) {
    db.write(|t| {
        t.execute_batch("insert into library (id, name, created_at) values (1, 'Livres', 0), (2, 'Autres', 0)")?;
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

#[tokio::test]
async fn paging_returns_every_item_once_and_in_order() {
    let server = Server::start().await;
    let db = &server.app.db;
    seed(db).await;
    // 19 divides 95: the last page is full and must still say it is the last.
    for (sort, limit) in
        [Sort::Title, Sort::Added].into_iter().flat_map(|s| [1, 10, 19, 95, 200].map(|l| (s, l)))
    {
        let (mut seen, mut items, mut after) = (HashSet::new(), Vec::new(), None::<String>);
        loop {
            let cursor = after.take();
            let page = db
                .read(move |c| catalog::page(c, 1, sort, None, cursor.as_deref(), limit))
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
    let server = Server::start().await;
    let db = &server.app.db;
    seed(db).await;

    let (status, libraries) = server.get("/api/v1/libraries").await;
    assert_eq!((status, libraries[1]["items"].as_i64()), (StatusCode::OK, Some(95)));

    let (_, first) = server.get("/api/v1/libraries/1/items?limit=5").await;
    assert_eq!(first["items"].as_array().unwrap().len(), 5);
    let next = first["next"].as_str().unwrap().replace(' ', "%20");
    let (status, second) =
        server.get(&format!("/api/v1/libraries/1/items?limit=5&after={next}")).await;
    assert_eq!(status, StatusCode::OK);
    assert_ne!(first["items"][0], second["items"][0]);

    let (_, all) = server.get("/api/v1/libraries/1/items?limit=4000000000").await;
    assert_eq!(all["items"].as_array().unwrap().len(), 95);

    assert_eq!(server.get("/healthcheck").await.0, StatusCode::OK);
    assert_eq!(server.get("/api/v1/libraries/1/items?after=nope").await.0, StatusCode::BAD_REQUEST);
    assert_eq!(server.get("/api/v1/libraries/9/items").await.0, StatusCode::NOT_FOUND);

    let (_, added) = server.get("/api/v1/libraries/1/items?sort=added&limit=1").await;
    assert_eq!(added["items"][0]["id"], 95);
    // A cursor by title does not fit a list by date.
    for query in ["sort=added&after=1:tome", "sort=size"] {
        let uri = format!("/api/v1/libraries/1/items?{query}");
        assert_eq!(server.get(&uri).await.0, StatusCode::BAD_REQUEST, "{query}");
    }
    // Neither a wrong API path nor a missing file may answer with the web page.
    for path in ["/api", "/api/", "/api/v1/nothing"] {
        assert_eq!(server.get(path).await.0, StatusCode::NOT_FOUND, "{path}");
    }
    assert_eq!(server.get("/_app/immutable/gone.js").await.0, StatusCode::NOT_FOUND);
    assert_eq!(server.get("/missing.png").await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn only_declared_names_reach_the_data() {
    let server = Server::start().await;
    let api = "/api/v1/libraries";
    let get_from = async |host: &str, uri: &str| {
        server.send(Method::GET, uri, &[("host", host)], None).await.status
    };
    for host in ["localhost:7733", "192.0.2.7", "[::1]:7733", "Books.Example.org"] {
        assert_eq!(get_from(host, api).await, StatusCode::OK, "{host}");
    }
    for host in ["evil.example:7733", "books.example.org.evil.example", "127.0.0.1.evil.example"] {
        assert_eq!(get_from(host, api).await, StatusCode::FORBIDDEN, "{host}");
        assert_eq!(get_from(host, "/").await, StatusCode::FORBIDDEN, "{host}");
    }
    assert_eq!(get_from("chapiton:7733", "/healthcheck").await, StatusCode::OK);
}

/// A list that reads or sorts the whole table is slow in any language.
#[tokio::test]
async fn listing_a_library_only_walks_its_index() {
    let server = Server::start().await;
    let db = &server.app.db;
    seed(db).await;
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

/// A phone that was offline, or a page that stayed open, may still use the number
/// of what was removed.
#[tokio::test]
async fn a_number_is_never_given_twice() {
    let server = Server::start().await;
    let db = &server.app.db;
    seed(db).await;
    let numbers = db.write(|t| {
        let first = one_of_each(t)?;
        for ((table, _), id) in NUMBERED.iter().zip(&first) {
            t.execute(&format!("delete from {table} where id = ?1"), [id])?;
        }
        Ok((first, one_of_each(t)?))
    });
    let (first, second) = numbers.await.unwrap();
    for (((table, _), first), second) in NUMBERED.iter().zip(first).zip(second) {
        assert!(second > first, "{table}: {second} after {first}");
    }

    // Whoever adds a table has to choose. These numbers only show something.
    let shown = ["listening", "person", "series"];
    let with_numbers =
        "select name from pragma_table_list as t where schema = 'main' and type = 'table'
         and exists (select 1 from pragma_table_info(t.name) where name = 'id' and pk = 1)
         order by name";
    let read = db.read(move |c| {
        let mut statement = c.prepare(with_numbers)?;
        let names = statement.query_map([], |row| row.get(0))?;
        Ok(names.collect::<rusqlite::Result<Vec<String>>>()?)
    });
    let mut known: Vec<_> = NUMBERED.iter().map(|(table, _)| *table).chain(shown).collect();
    known.sort_unstable();
    assert_eq!(read.await.unwrap(), known);
}

#[tokio::test]
async fn a_failed_write_changes_nothing_and_stops_nothing() {
    let server = Server::start().await;
    let db = &server.app.db;
    let insert = "insert into library (id, name, created_at) values (1, 'a', 0)";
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
    let server = Server::start().await;
    let db = &server.app.db;
    for _ in 0..20 {
        let result: Result<(), _> = db.read(|_| panic!("expected by this test")).await;
        assert!(matches!(result, Err(Error::Interrupted)));
    }
    assert_eq!(server.get("/healthcheck").await.0, StatusCode::OK);
}

/// A reader that does not come back is replaced by a new one, so those that were
/// opened say it: there are never more than four.
#[tokio::test]
async fn a_reader_comes_back_from_everything() {
    let server = Server::start().await;
    let db = &server.app.db;
    let opened = Arc::new(AtomicI64::new(0));
    // Each one keeps its number in its own memory.
    let number = {
        let opened = Arc::clone(&opened);
        move |reader: &Connection| {
            reader.execute_batch("create temp table if not exists reader (number)")?;
            let sql = "select number from temp.reader";
            if reader.query_row(sql, [], |row| row.get::<_, i64>(0)).optional()?.is_none() {
                let number = opened.fetch_add(1, Ordering::Relaxed);
                reader.execute("insert into temp.reader values (?1)", [number])?;
            }
            Ok(())
        }
    };
    for _ in 0..5 {
        db.read(number.clone()).await.unwrap();
    }
    assert_eq!(opened.load(Ordering::Relaxed), 1, "a quiet server needs only one");

    let copy = server.dir.path().join("copy.db");
    db.read({
        let copy = copy.to_str().unwrap().to_owned();
        move |reader| Ok(reader.execute("vacuum into ?1", [copy])?)
    })
    .await
    .unwrap();
    for _ in 0..3 {
        let reads: Vec<_> = (0..40)
            .map(|place| {
                let (db, number) = (db.clone(), number.clone());
                tokio::spawn(async move {
                    db.read(move |reader| {
                        number(reader)?;
                        std::thread::sleep(Duration::from_millis(1));
                        match place % 4 {
                            0 => panic!("expected by this test"),
                            1 => Err(Error::NotFound),
                            _ => Ok(()),
                        }
                    })
                    .await
                })
            })
            .collect();
        // Some clients leave before their turn, others in the middle.
        for (place, read) in reads.into_iter().enumerate() {
            if place % 4 == 3 {
                read.abort();
            }
            let _ = timeout(Duration::from_secs(5), read).await.expect("a read waits for ever");
        }
        db.replace(copy.clone()).await.unwrap();
    }
    let opened = opened.load(Ordering::Relaxed);
    assert!(opened <= 4, "{opened} readers were opened");
}

/// Too many files are open, for a moment.
#[tokio::test]
async fn when_no_file_can_be_opened_the_open_readers_do_the_work() {
    let dir = TempDir::new().unwrap();
    let (path, away) = (dir.path().join("test.db"), dir.path().join("away.db"));
    let (db, _writer) = Db::open(&path).unwrap();
    // Many at once. Returns how many had an answer.
    let read = async |count| {
        let read = |reader: &Connection| {
            std::thread::sleep(Duration::from_millis(1));
            Ok(reader.query_row("select 1", [], |_| Ok(()))?)
        };
        let start = |_| {
            let db = db.clone();
            tokio::spawn(async move { db.read(read).await })
        };
        let mut answers = 0;
        for read in (0..count).map(start).collect::<Vec<_>>() {
            let read = timeout(Duration::from_secs(5), read).await.expect("a read waits for ever");
            answers += usize::from(read.unwrap().is_ok());
        }
        answers
    };
    // Without any reader it is an error, and those that fail keep no place.
    fs::rename(&path, &away).unwrap();
    assert_eq!(read(5).await, 0);
    fs::rename(&away, &path).unwrap();
    assert_eq!(read(1).await, 1);
    fs::rename(&path, &away).unwrap();
    assert_eq!(read(40).await, 40);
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
