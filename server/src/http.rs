use axum::{
    Json, Router,
    extract::{Path, Query, State},
    routing::get,
};
use serde::Deserialize;

use crate::{
    Error, Result,
    catalog::{self, Library, Page},
    db::Db,
    web,
};

pub fn router(db: Db) -> Router {
    Router::new()
        .route("/healthcheck", get(healthcheck))
        .route("/api/v1/libraries", get(libraries))
        .route("/api/v1/libraries/{id}/items", get(items))
        // An unknown API path is an error, never the web page.
        .route("/api/{*path}", axum::routing::any(async || Error::NotFound))
        .fallback_service(get(web::serve))
        .with_state(db)
}

/// Healthy means that the database answers, not only that the port is open.
async fn healthcheck(State(db): State<Db>) -> Result<&'static str> {
    db.read(|connection| Ok(connection.query_row("select 1", [], |_| Ok("OK"))?)).await
}

async fn libraries(State(db): State<Db>) -> Result<Json<Vec<Library>>> {
    db.read(catalog::libraries).await.map(Json)
}

#[derive(Deserialize)]
struct PageQuery {
    after: Option<String>,
    limit: Option<u32>,
}

async fn items(
    State(db): State<Db>,
    Path(library): Path<i64>,
    Query(query): Query<PageQuery>,
) -> Result<Json<Page>> {
    db.read(move |connection| {
        catalog::page(connection, library, query.after.as_deref(), query.limit.unwrap_or(50))
    })
    .await
    .map(Json)
}
