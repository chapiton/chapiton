//! Plays the files, and remembers where each person is.

use axum::Router;

use crate::app::App;

pub fn routes() -> Router<App> {
    Router::new()
}
