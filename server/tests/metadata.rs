#![allow(clippy::unwrap_used)]

mod common;

use chapiton::{
    Error,
    metadata::{self, Metadata, Volume},
};
use common::Server;
use rusqlite::{Transaction, types::FromSql};
use serde_json::json;

fn book(title: &str, authors: &[&str], series: &[(&str, &str)]) -> Metadata {
    Metadata {
        title: title.to_owned(),
        authors: authors.iter().map(|&name| name.to_owned()).collect(),
        series: series
            .iter()
            .map(|&(name, number)| Volume { name: name.to_owned(), number: number.to_owned() })
            .collect(),
        ..Metadata::default()
    }
}

fn add(t: &Transaction, id: i64, metadata: &Metadata) -> chapiton::Result<()> {
    t.execute("insert or ignore into library (id, name, created_at) values (1, 'Livres', 0)", [])?;
    t.execute(
        "insert into item (id, library_id, title, sort_title, added_at) values (?1, 1, '', '', 0)",
        [id],
    )?;
    metadata::write(t, id, metadata)
}

fn one<T: FromSql>(t: &Transaction, sql: &str) -> T {
    t.query_row(sql, [], |row| row.get(0)).unwrap()
}

#[tokio::test]
async fn a_series_exists_once_and_is_in_order() {
    let server = Server::start().await;
    let check = server.app.db.write(|t| {
        let volumes = [("10", "Saga: X"), ("2", "saga x"), ("", "SAGA X"), ("2.5", "Sága X")];
        for (id, (number, name)) in (1..).zip(volumes) {
            add(t, id, &book(&format!("Livre {id}"), &["Zoé Durand"], &[(name, number)]))?;
        }
        assert_eq!(one::<i64>(t, "select count(*) from series"), 1);
        assert_eq!(one::<i64>(t, "select books from series"), 4);
        let order = "select group_concat(item_id) from (select item_id from item_series
                     order by series_id, number, sort_title, item_id)";
        assert_eq!(one::<String>(t, order), "2,4,1,3");
        assert_eq!(one::<i64>(t, "select books from person where key = 'zoe durand'"), 4);

        t.execute("delete from item where id in (1, 2, 3)", [])?;
        assert_eq!(one::<i64>(t, "select books from series"), 1);
        metadata::write(t, 4, &book("Seul", &[], &[]))?;
        metadata::clean(t)?;
        assert_eq!(one::<i64>(t, "select count(*) from series"), 0);
        assert_eq!(one::<i64>(t, "select count(*) from person"), 0);
        Ok(())
    });
    check.await.unwrap();
}

#[tokio::test]
async fn what_is_written_is_read_back_and_found() {
    let server = Server::start().await;
    let check = server.app.db.write(|t| {
        let mut full = book("L’Œuvre au noir", &["Marguerite Durand", "A. B."], &[("Cycle", "1")]);
        full.narrators = vec!["Jean Petit".to_owned()];
        full.genres = vec!["Roman".to_owned()];
        full.year = Some(1968);
        full.asin = Some("B000000001".to_owned());
        full.description = "Une histoire.".to_owned();
        add(t, 1, &full)?;
        assert_eq!(metadata::read(t, 1)?, full);
        assert_eq!(one::<String>(t, "select author from item"), "Marguerite Durand, A. B.");
        let found = |t: &Transaction, words: &str| -> i64 {
            let sql = "select count(*) from item_search where item_search match ?1";
            t.query_row(sql, [words], |row| row.get(0)).unwrap()
        };
        assert_eq!((found(t, "oeuv*"), found(t, "petit"), found(t, "cycle")), (1, 1, 1));
        metadata::write(t, 1, &book("Autre", &[], &[]))?;
        assert_eq!((found(t, "oeuv*"), found(t, "autre")), (0, 1));
        t.execute("delete from item", [])?;
        assert_eq!(found(t, "autre"), 0);
        Ok(())
    });
    check.await.unwrap();
}

#[tokio::test]
async fn a_scan_keeps_what_a_person_corrected() {
    let server = Server::start().await;
    let check = server.app.db.write(|t| {
        add(t, 1, &book("titre faux", &["Zoé Durand"], &[]))?;
        let changes = json!({ "title": "Le bon titre", "year": 2020 });
        metadata::edit(t, 1, changes.as_object().unwrap().clone())?;

        metadata::write_found(t, 1, &book("titre faux", &["Zoé Martin"], &[]))?;
        let now = metadata::read(t, 1)?;
        assert_eq!((now.title.as_str(), now.year), ("Le bon titre", Some(2020)));
        assert_eq!(now.authors, ["Zoé Martin"]);

        // Given back to the scan.
        metadata::edit(t, 1, json!({ "title": null }).as_object().unwrap().clone())?;
        metadata::write_found(t, 1, &book("titre des fichiers", &[], &[]))?;
        assert_eq!(metadata::read(t, 1)?.title, "titre des fichiers");
        for wrong in [json!({ "nothing": 1 }), json!({ "year": "x" }), json!({ "title": " " })] {
            let refused = metadata::edit(t, 1, wrong.as_object().unwrap().clone());
            assert!(matches!(refused, Err(Error::BadRequest(_))), "{wrong}");
        }
        Ok(())
    });
    check.await.unwrap();
}
