//! Copies of the database, and the way back.

use axum::Router;

use crate::app::App;

pub fn admin_routes() -> Router<App> {
    Router::new()
}
