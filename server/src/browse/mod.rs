//! Finds a book: its page, the search, the series, the people and the lists.

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, Query, State},
    middleware::from_fn,
    routing::{delete, get, patch, put},
};
use serde::Deserialize;

use crate::{
    Result,
    accounts::require_admin,
    app::App,
    catalog::{self, Library, Page, Sort, page_size},
    db::Db,
};

pub mod book;
pub mod lists;
pub mod names;
pub mod search;

/// Of what a listener sends.
const MAX_BODY: usize = 16 * 1024;

pub fn routes() -> Router<App> {
    // At the same address as the page of the book, which is for everyone.
    let corrections = patch(book::edit)
        .delete(book::remove)
        .layer(DefaultBodyLimit::max(book::MAX_BODY))
        .route_layer(from_fn(require_admin));
    Router::new()
        .route("/libraries", get(libraries))
        .route("/libraries/{id}/items", get(items))
        .route("/libraries/{id}/series", get(names::all_series))
        .route("/libraries/{id}/authors", get(names::authors))
        .route("/libraries/{id}/narrators", get(names::narrators))
        .route("/series/{id}", get(names::one_series))
        .route("/series/{id}/items", get(names::books_of_series))
        .route("/people/{id}", get(names::one_person))
        .route("/people/{id}/items", get(names::books_of_person))
        .route("/search", get(search::search))
        .route("/items/{id}", get(book::show).merge(corrections))
        .route("/lists", get(lists::all).post(lists::create))
        .route("/lists/{id}", get(lists::one).patch(lists::change).delete(lists::remove))
        .route("/lists/{id}/items", get(lists::books).post(lists::add_book))
        .route("/lists/{id}/items/{item}", delete(lists::remove_book).patch(lists::move_book))
        .layer(DefaultBodyLimit::max(MAX_BODY))
}

pub fn admin_routes() -> Router<App> {
    Router::new()
        .route("/items/{id}/chapters", put(book::set_chapters).delete(book::forget_chapters))
        .layer(DefaultBodyLimit::max(book::MAX_BODY))
}

/// Which part of a list to read.
#[derive(Deserialize)]
pub struct Part {
    /// Starts at this letter. `after` wins over it.
    from: Option<String>,
    after: Option<String>,
    limit: Option<u32>,
}

async fn libraries(State(db): State<Db>) -> Result<Json<Vec<Library>>> {
    db.read(catalog::libraries).await.map(Json)
}

#[derive(Deserialize)]
struct Order {
    #[serde(default)]
    sort: Sort,
}

async fn items(
    State(db): State<Db>,
    Path(library): Path<i64>,
    Query(Order { sort }): Query<Order>,
    Query(part): Query<Part>,
) -> Result<Json<Page>> {
    db.read(move |connection| {
        let (from, after) = (part.from.as_deref(), part.after.as_deref());
        catalog::page(connection, library, sort, from, after, page_size(part.limit))
    })
    .await
    .map(Json)
}
