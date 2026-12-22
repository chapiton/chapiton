//! Finds a book: its page, the search, the series, the people and the lists.

use axum::Router;

use crate::app::App;

pub fn routes() -> Router<App> {
    Router::new()
}

pub fn admin_routes() -> Router<App> {
    Router::new()
}
