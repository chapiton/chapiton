//! What every request and every background job can use.

use std::{
    path::Path,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use axum::extract::FromRef;

use crate::{
    accounts::Gate, backup::Turns, body::Patience, db::Db, import, jobs::Jobs, requests::Requests,
    scan::watch::Watch, services::Outside,
};

/// Cheap to clone.
#[derive(Clone)]
pub struct App {
    pub db: Db,
    /// Holds the database and the pictures.
    pub data_dir: Arc<Path>,
    pub jobs: Jobs,
    pub outside: Outside,
    pub patience: Patience,
    pub(crate) requests: Requests,
    pub(crate) gate: Arc<Gate>,
    pub(crate) watch: Arc<Watch>,
    pub(crate) backups: Arc<Turns>,
    pub(crate) import: Arc<import::Waiting>,
}

impl App {
    pub fn new(db: Db, data_dir: &Path) -> Self {
        Self {
            db,
            data_dir: data_dir.into(),
            jobs: Jobs::default(),
            outside: Outside::default(),
            patience: Patience::default(),
            requests: Requests::default(),
            gate: Arc::default(),
            watch: Arc::default(),
            backups: Arc::default(),
            import: Arc::default(),
        }
    }
}

impl FromRef<App> for Db {
    fn from_ref(app: &App) -> Self {
        app.db.clone()
    }
}

/// Every date in the database and in the API: milliseconds since 1970, UTC.
pub fn now_ms() -> i64 {
    let elapsed = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    elapsed.as_millis() as i64
}
