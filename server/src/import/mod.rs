//! Moving in from Audiobookshelf: the people of a running server, where they
//! are in their books, and their bookmarks.
//!
//! The administrator first looks at what would be found, then chooses who goes
//! where. The address and the token of the other server stay in memory, until
//! the import has read them: they are not in the database, nor in the log.

mod loose;
pub mod matching;
mod people;
mod source;

use std::{
    collections::HashSet,
    sync::{Mutex, PoisonError},
    time::Duration,
};

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, State},
    http::StatusCode,
    routing::{get, post},
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::{
    Error, Result,
    accounts::{self, Proven, Role},
    app::{App, now_ms},
    jobs::{self, Kind, Task},
    settings, text,
};
use matching::{Books, Library};
use people::{Found, Written};
use source::Source;

/// People in one import.
const MAX_PEOPLE: usize = 200;
const MAX_BODY: usize = 256 * 1024;
/// Somebody waits for the answer of a look.
const PATIENCE: Duration = Duration::from_secs(2 * 60);
/// Where the last import is kept, among the settings.
const LAST: &str = "import.audiobookshelf";

pub const KIND: Kind = Kind {
    name: "import.audiobookshelf",
    heavy: false,
    timeout: Duration::from_secs(2 * 60 * 60),
    // Doing it again needs the token, which is gone by then.
    attempts: 1,
    run: |app, task| Box::pin(run(app, task)),
};

/// What the import that waits needs to read the other server. It is taken out
/// when the import starts, and lost when the server stops.
#[derive(Default)]
pub(crate) struct Waiting(Mutex<Option<(i64, Source)>>);

impl Waiting {
    fn set(&self, job: i64, source: Source) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some((job, source));
    }

    /// Only for the job that it was given for: an older one may run again.
    fn take(&self, job: i64) -> Option<Source> {
        let mut waiting = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        waiting.take_if(|(owner, _)| *owner == job).map(|(_, source)| source)
    }
}

pub fn admin_routes() -> Router<App> {
    Router::new()
        .route("/import/audiobookshelf", get(last).post(start))
        .route("/import/audiobookshelf/look", post(answer_look))
        .layer(DefaultBodyLimit::max(MAX_BODY))
}

#[derive(Deserialize)]
pub struct Server {
    address: String,
    /// Of an administrator of that server.
    token: String,
}

impl Server {
    fn source(&self, app: &App) -> Result<Source> {
        Source::new(app.outside.client()?, &self.address, &self.token)
    }
}

/// What an import would bring. Nothing is written.
#[derive(Serialize)]
pub struct Look {
    /// Of Audiobookshelf. Empty if it does not say.
    version: String,
    libraries: Vec<Library>,
    /// The first 200 books that are not here.
    left_out: Vec<matching::LeftOut>,
    people: Vec<Person>,
}

#[derive(Serialize)]
struct Person {
    /// On the other server.
    id: String,
    name: String,
    /// The one that has the same name here.
    account: Option<Account>,
    positions: usize,
    bookmarks: usize,
    left_out: people::LeftOut,
    /// Why nothing could be read about this person, or empty.
    error: String,
}

#[derive(Serialize)]
struct Account {
    id: i64,
    name: String,
}

async fn answer_look(State(app): State<App>, Json(server): Json<Server>) -> Result<Json<Look>> {
    look(&app, &server, PATIENCE).await.map(Json)
}

/// A server that sends one byte from time to time never seems to be gone, so
/// `limit` is for the whole of it.
pub async fn look(app: &App, server: &Server, limit: Duration) -> Result<Look> {
    let slow = "this Audiobookshelf is too slow: it did not tell everything in 2 minutes";
    let look = tokio::time::timeout(limit, read_all(app, server)).await;
    look.unwrap_or_else(|_| Err(Error::Service(slow.to_owned())))
}

async fn read_all(app: &App, server: &Server) -> Result<Look> {
    let source = server.source(app)?;
    let version = source.version().await?;
    let names = source.people().await?;
    let books = Books::read(app, &source, None).await?;
    let mut people = Vec::with_capacity(names.len());
    for person in names {
        let key = text::key(&person.name.text);
        let account = app.db.read(move |connection| account_named(connection, &key)).await?;
        let (found, error) = match source.person(&person.id).await {
            Ok(person) => (Found::new(person, &books), String::new()),
            Err(Error::Service(why)) => (Found::default(), why),
            Err(error) => return Err(error),
        };
        people.push(Person {
            id: person.id,
            name: person.name.text,
            account,
            positions: found.positions.len(),
            bookmarks: found.bookmarks.len(),
            left_out: found.left_out,
            error,
        });
    }
    let Books { libraries, left_out, .. } = books;
    Ok(Look { version, libraries, left_out, people })
}

fn account_named(connection: &Connection, key: &str) -> Result<Option<Account>> {
    let account = connection
        .prepare_cached("select id, name from user where key = ?1")?
        .query_row([key], |row| Ok(Account { id: row.get(0)?, name: row.get(1)? }))
        .optional()?;
    Ok(account)
}

#[derive(Deserialize)]
struct Start {
    #[serde(flatten)]
    server: Server,
    /// Whoever is not in it is left out.
    people: Vec<Choice>,
}

/// Where a person of the other server goes: one of the two.
#[derive(Deserialize)]
struct Choice {
    id: String,
    account: Option<i64>,
    new: Option<NewAccount>,
}

#[derive(Deserialize)]
struct NewAccount {
    name: String,
    password: String,
    role: Role,
}

enum Goal {
    Account(i64),
    New { name: String, hash: String, role: Role },
}

/// The last import, finished or not. Kept in the database.
#[derive(Default, Serialize, Deserialize)]
struct Import {
    /// The job that does it.
    job: i64,
    started_at: i64,
    finished_at: Option<i64>,
    /// Why it stopped before the end, or what went wrong first. Or empty.
    error: String,
    libraries: Vec<Library>,
    /// The first 200 books that are not here.
    left_out: Vec<matching::LeftOut>,
    people: Vec<Imported>,
}

#[derive(Serialize, Deserialize)]
struct Imported {
    /// On the other server.
    id: String,
    name: String,
    /// The number of the account here.
    account: i64,
    #[serde(flatten)]
    written: Written,
    left_out: people::LeftOut,
    error: String,
}

/// Creates the new accounts and queues the import. All of it, or nothing.
async fn start(
    State(app): State<App>,
    Proven(admin): Proven,
    Json(form): Json<Start>,
) -> Result<(StatusCode, Json<Option<Last>>)> {
    let source = form.server.source(&app)?;
    if form.people.is_empty() || form.people.len() > MAX_PEOPLE {
        return Err(Error::BadRequest("choose between 1 and 200 people"));
    }
    let mut seen = HashSet::new();
    if !form.people.iter().all(|choice| seen.insert(choice.id.as_str())) {
        return Err(Error::BadRequest("somebody is there twice"));
    }
    // Their positions would mix, and nobody could tell them apart afterwards.
    let mut accounts = HashSet::new();
    if !form.people.iter().filter_map(|choice| choice.account).all(|id| accounts.insert(id)) {
        return Err(Error::BadRequest("two people cannot move into the same account"));
    }
    // Wrong names and passwords are said before the long part.
    for choice in &form.people {
        match (&choice.account, &choice.new) {
            (Some(_), None) => {}
            (None, Some(new)) => accounts::check_new(&new.name, &new.password)?,
            _ => return Err(Error::BadRequest("each person needs an account or a new one")),
        }
    }
    // A token that is refused must not leave new accounts behind.
    source.version().await?;
    let mut known: HashSet<_> =
        source.people().await?.into_iter().map(|person| person.id).collect();
    known.remove("");
    if !form.people.iter().all(|choice| known.contains(&choice.id)) {
        return Err(Error::BadRequest("somebody is not on this Audiobookshelf"));
    }

    let mut goals = Vec::with_capacity(form.people.len());
    for Choice { id, account, new } in form.people {
        let goal = match (account, new) {
            (_, Some(NewAccount { name, password, role })) => {
                Goal::New { name, hash: app.gate.hash(password).await?, role }
            }
            (Some(account), None) => Goal::Account(account),
            (None, None) => continue,
        };
        goals.push((id, goal));
    }
    let waiting = app.clone();
    app.db
        .write(move |t| {
            accounts::still_admin(t, admin.session)?;
            accounts::recent_proof(t, admin.session)?;
            let unfinished: bool = t.query_row(
                "select exists (select 1 from job
                     where state in ('queued', 'running') and kind = ?1)",
                [KIND.name],
                |row| row.get(0),
            )?;
            if unfinished {
                return Err(Error::Conflict("an import is already running"));
            }
            let mut people = Vec::with_capacity(goals.len());
            for (id, goal) in goals {
                people.push((id, account_of(t, admin.session, goal)?));
            }
            let payload = serde_json::to_value(people)?;
            jobs::enqueue(t, &KIND, "", &payload, Duration::ZERO)?;
            let job = t.query_row(
                "select id from job where kind = ?1 and key = '' and state = 'queued'",
                [KIND.name],
                |row| row.get(0),
            )?;
            settings::set(t, LAST, &Import { job, started_at: now_ms(), ..Import::default() })?;
            // Before the commit: the job may start right after it.
            waiting.import.set(job, source);
            Ok(())
        })
        .await?;
    app.jobs.wake();
    Ok((StatusCode::CREATED, last(State(app)).await?))
}

fn account_of(t: &rusqlite::Transaction, asker: i64, goal: Goal) -> Result<i64> {
    match goal {
        Goal::New { name, hash, role } => {
            accounts::create_user_for(t, Some(asker), &name, &hash, role)
        }
        Goal::Account(id) => {
            let sql = "select id from user where id = ?1";
            let known = t.query_row(sql, [id], |row| row.get(0)).optional()?;
            known.ok_or(Error::BadRequest("there is no such account"))
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "lowercase")]
enum Progress {
    Queued,
    Running,
    Done,
    Failed,
}

#[derive(Serialize)]
struct Last {
    state: Progress,
    /// From 0 to 1000.
    progress: i64,
    #[serde(flatten)]
    import: Import,
}

/// Null if there never was an import.
async fn last(State(app): State<App>) -> Result<Json<Option<Last>>> {
    app.db.read(read_last).await.map(Json)
}

fn read_last(connection: &Connection) -> Result<Option<Last>> {
    let Some(mut import) = settings::get::<Import>(connection, LAST)? else { return Ok(None) };
    if import.finished_at.is_some() {
        let state = if import.error.is_empty() { Progress::Done } else { Progress::Failed };
        return Ok(Some(Last { state, progress: 1000, import }));
    }
    let job: Option<(String, i64, String, Option<i64>)> = connection
        .query_row(
            "select state, progress, error, finished_at from job where id = ?1 and kind = ?2",
            params![import.job, KIND.name],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()?;
    let (state, progress, error, finished_at) = job.unwrap_or_default();
    let state = match state.as_str() {
        "queued" => Progress::Queued,
        "running" => Progress::Running,
        // Stopped before it could say so itself.
        _ => {
            import.error = if error.is_empty() { STOPPED.to_owned() } else { error };
            import.finished_at = finished_at.or(Some(import.started_at));
            Progress::Failed
        }
    };
    Ok(Some(Last { state, progress, import }))
}

const STOPPED: &str =
    "the import stopped before the end: start it again, nothing will be there twice";

async fn run(app: App, task: Task) -> Result<()> {
    let source = app.import.take(task.id);
    let stored = app.db.read(|connection| settings::get::<Import>(connection, LAST)).await?;
    // Another import took its place since.
    let Some(mut import) = stored.filter(|import| import.job == task.id) else {
        return Err(Error::Service(STOPPED.to_owned()));
    };
    let outcome = match source {
        Some(source) => bring(&app, &task, &source, &mut import).await,
        // The server has started again since.
        None => Err(Error::Service(STOPPED.to_owned())),
    };
    import.finished_at = Some(now_ms());
    import.error = match &outcome {
        Ok(()) => String::new(),
        Err(Error::Service(why)) => why.clone(),
        Err(Error::Conflict(why)) => (*why).to_owned(),
        Err(_) => STOPPED.to_owned(),
    };
    save(&app, &import).await?;
    outcome
}

/// Unless a newer import has begun: this one was cancelled, and is ending.
async fn save(app: &App, import: &Import) -> Result<()> {
    let started_at = import.started_at;
    let import = serde_json::to_value(import)?;
    app.db
        .write(move |t| match settings::get::<Import>(t, LAST)? {
            Some(last) if last.started_at == started_at => settings::set(t, LAST, &import),
            _ => Ok(()),
        })
        .await
}

async fn bring(app: &App, task: &Task, source: &Source, import: &mut Import) -> Result<()> {
    let people: Vec<(String, i64)> = serde_json::from_value(task.payload.clone())?;
    let mut books = Books::read(app, source, Some(task)).await?;
    import.libraries = std::mem::take(&mut books.libraries);
    import.left_out = std::mem::take(&mut books.left_out);
    let mut first_error = None;
    let all = people.len();
    for (done, (id, account)) in people.into_iter().enumerate() {
        task.stop.check()?;
        let mut imported = Imported {
            id,
            account,
            name: String::new(),
            written: Written::default(),
            left_out: people::LeftOut::default(),
            error: String::new(),
        };
        let outcome = match source.person(&imported.id).await {
            Ok(person) => {
                imported.name.clone_from(&person.name.text);
                let mut found = Found::new(person, &books);
                imported.left_out = std::mem::take(&mut found.left_out);
                people::write(app, task, account, found, &mut imported.written).await
            }
            Err(error) => Err(error),
        };
        // Whatever happens to one person, the others move in.
        match outcome {
            Ok(()) => {}
            Err(error @ (Error::Service(_) | Error::Conflict(_))) => {
                imported.error = error.to_string();
                first_error.get_or_insert(error);
            }
            Err(error) => return Err(error),
        }
        import.people.push(imported);
        save(app, import).await?;
        jobs::report(app, task, (500 + 500 * (done + 1) / all) as u16).await?;
    }
    first_error.map_or(Ok(()), Err)
}
