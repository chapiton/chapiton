//! Books that people ask for: found, fetched and put in the library without
//! anybody touching anything.
//!
//! `people` and `admin` are the addresses, `flow` is what goes on without a
//! person. A request has one `State`. Every change of it is one transaction,
//! which also adds the job of the next step: a server that stops anywhere goes
//! on from there.

pub mod choose;
pub mod shelve;

mod admin;
mod editions;
mod flow;
mod folders;
mod people;
mod settings;
mod sites;
mod torrents;

use std::{
    path::Path,
    pin::Pin,
    sync::{Arc, OnceLock},
    time::Duration,
};

use axum::{
    Router,
    routing::{delete, get, post, put},
};
use rusqlite::{
    ToSql,
    types::{Assign, FromSql, FromSqlError, FromSqlResult, ValueRef},
};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

pub use admin::{ALL, BY_STATE, KEPT, TO_DO};
pub use editions::{IN_LIBRARY, IN_REQUESTS};
pub use flow::{SEARCH, SHELVE, WATCH, keep_what_was_leaving, plan};
pub use people::MINE;
pub use settings::take_permissions_back;
pub use sites::keep as keep_the_sites;

use crate::{Result, app::App, jobs::Task, metadata::Metadata, services::prowlarr::Release};
use choose::Ranked;
use shelve::{Shelved, Trust};

/// The book that somebody asked for, as the catalogue describes it.
#[derive(Debug, Clone, Default)]
pub struct Wanted {
    pub metadata: Metadata,
    /// 0 if the catalogue does not say it.
    pub duration_ms: i64,
}

/// Where a request is. The names are those of the database and of the API.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Asked,
    Searching,
    Downloading,
    Shelving,
    Done,
    Stopped,
    Refused,
}

impl State {
    const ALL: [Self; 7] = [
        Self::Asked,
        Self::Searching,
        Self::Downloading,
        Self::Shelving,
        Self::Done,
        Self::Stopped,
        Self::Refused,
    ];

    const fn name(self) -> &'static str {
        match self {
            Self::Asked => "asked",
            Self::Searching => "searching",
            Self::Downloading => "downloading",
            Self::Shelving => "shelving",
            Self::Done => "done",
            Self::Stopped => "stopped",
            Self::Refused => "refused",
        }
    }
}

impl ToSql for State {
    fn to_sql(&self, to: Assign<'_>) -> rusqlite::Result<()> {
        self.name().to_sql(to)
    }
}

impl FromSql for State {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        let name = value.as_str()?;
        Self::ALL.into_iter().find(|state| state.name() == name).ok_or(FromSqlError::InvalidType)
    }
}

pub type Shelving<'a> = Pin<Box<dyn Future<Output = Result<Shelved>> + Send + 'a>>;
pub type Cleaning<'a> = Pin<Box<dyn Future<Output = Result<()>> + Send + 'a>>;

/// What the tests change: the decisions about a book, and the pace.
pub struct Rules {
    pub rank: fn(&Wanted, Vec<Release>) -> Vec<Ranked>,
    pub shelve: for<'a> fn(&'a App, &'a Task, &'a Path, &'a Wanted, i64, Trust) -> Shelving<'a>,
    pub clean: for<'a> fn(&'a App, &'a Wanted, i64) -> Cleaning<'a>,
    /// Between two looks at the downloads while one of them moves.
    pub look: Duration,
}

impl Default for Rules {
    fn default() -> Self {
        Self {
            rank: choose::rank,
            shelve: |app, task, source, book, folder, trust| {
                Box::pin(shelve::shelve(app, task, source, book, folder, trust))
            },
            clean: |app, book, folder| Box::pin(shelve::clean(app, book, folder)),
            look: Duration::from_secs(30),
        }
    }
}

/// Cheap to clone.
#[derive(Clone, Default)]
pub struct Requests(Arc<Shared>);

#[derive(Default)]
struct Shared {
    rules: OnceLock<Rules>,
    /// Held while a program receives a torrent or loses one: the same torrent
    /// may be wanted again while it leaves.
    programs: Mutex<()>,
    /// Held while a kept torrent is written, read or removed.
    torrents: Mutex<()>,
}

impl Requests {
    fn rules(&self) -> &Rules {
        self.0.rules.get_or_init(Rules::default)
    }
}

/// Before the first job, or it does nothing.
pub fn set_rules(app: &App, rules: Rules) {
    let _ = app.requests.0.rules.set(rules);
}

pub fn routes() -> Router<App> {
    Router::new()
        .route("/requests", get(people::mine).post(people::ask))
        .route("/requests/asked", get(people::asked))
        .route("/requests/{id}", delete(people::take_back))
}

pub fn admin_routes() -> Router<App> {
    Router::new()
        .route("/requests/all", get(admin::all))
        .route("/requests/{id}/accept", post(admin::accept))
        .route("/requests/{id}/refuse", post(admin::refuse))
        .route("/requests/{id}/retry", post(admin::retry))
        .route("/requests/{id}/confirm", post(admin::confirm))
        .route("/requests/{id}/next", post(admin::next))
        .route("/requests/{id}/releases", get(admin::releases).post(admin::take))
        .route("/requests/settings", get(settings::show).put(settings::change))
        .route("/requests/trackers", get(settings::trackers))
        .route(
            "/requests/trackers/{id}",
            put(settings::change_tracker).delete(settings::forget_tracker),
        )
        .route("/requests/files", get(admin::kept))
        .route("/requests/files/{id}", delete(admin::forget_kept))
}
