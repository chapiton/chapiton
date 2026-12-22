//! Finds the books in the folders of a library.

use axum::Router;

use crate::app::App;

pub fn routes() -> Router<App> {
    Router::new()
}

pub fn admin_routes() -> Router<App> {
    Router::new()
}
