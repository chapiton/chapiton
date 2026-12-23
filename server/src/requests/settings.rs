//! What an administrator chose for the requests.

use axum::{
    Json,
    extract::{Path, State as AppState},
    http::StatusCode,
};
use rusqlite::{Connection, Transaction};
use serde::{Deserialize, Serialize};

use super::{State, flow};
use crate::{
    Error, Result, access,
    app::App,
    services::{Program, prowlarr},
    settings,
};

const KEY: &str = "requests";
const TRACKERS: &str = "requests.trackers";
const TAKEN_BACK: &str = "requests.permissions_taken_back";
const MAX_WAITING: i64 = 1000;
/// A month.
const MAX_STALLED_HOURS: i64 = 720;
const MAX_TRACKERS: usize = 500;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    /// Nothing is looked for until an administrator accepted the request.
    must_accept: bool,
    /// Where the books go: a row of `library_folder`. If there is only one, it
    /// does not have to be chosen.
    folder: Option<i64>,
    /// How many requests of one person may wait at the same time, and how many
    /// books they may ask for within an hour.
    pub max_waiting: i64,
    /// A download that stood still for this long is given up.
    pub stalled_hours: i64,
}

impl Default for Settings {
    fn default() -> Self {
        Self { must_accept: false, folder: None, max_waiting: 10, stalled_hours: 24 }
    }
}

impl Settings {
    /// An administrator does not have to accept what they ask for themselves.
    pub fn first_state(&self, is_admin: bool) -> State {
        if self.must_accept && !is_admin { State::Asked } else { State::Searching }
    }
}

/// Where the releases of a tracker may go.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    /// The first one that takes a release has it.
    pub programs: Vec<Program>,
    /// Its private torrents may go to TorBox, whose servers use the account of
    /// the person there. Never true unless an administrator said so.
    #[serde(default)]
    pub private_to_torbox: bool,
}

impl Rule {
    fn usual(private: bool) -> Self {
        let programs = if private {
            vec![Program::Qbittorrent]
        } else {
            vec![Program::Torbox, Program::Qbittorrent]
        };
        Self { programs, private_to_torbox: false }
    }
}

/// The rule of one tracker. Both the number and the name must agree: another
/// Prowlarr gives the same number to another site, which nobody chose.
#[derive(Clone, Serialize, Deserialize)]
struct Chosen {
    id: i64,
    name: String,
    programs: Vec<Program>,
    private_to_torbox: bool,
}

pub fn read(connection: &Connection) -> Result<Settings> {
    Ok(settings::get(connection, KEY)?.unwrap_or_default())
}

/// `None` if an administrator has to choose it.
pub fn folder(connection: &Connection) -> Result<Option<i64>> {
    let chosen = read(connection)?.folder;
    let mut statement = connection.prepare_cached("select id from library_folder order by id")?;
    let all = statement.query_map([], |row| row.get(0))?.collect::<rusqlite::Result<Vec<i64>>>()?;
    Ok(match (chosen, all.as_slice()) {
        (Some(chosen), all) if all.contains(&chosen) => Some(chosen),
        (None, [only]) => Some(*only),
        _ => None,
    })
}

/// Everything that is not known to be public is private.
pub async fn rule(app: &App, name: &str, id: i64, private: bool) -> Result<Rule> {
    let chosen = app.db.read(chosen).await?;
    let chosen = chosen.into_iter().find(|one| one.id == id && one.name == name);
    Ok(chosen.map_or_else(|| Rule::usual(private), Rule::from))
}

/// Whether an administrator said that TorBox may have the private torrents of this
/// tracker.
pub fn is_private_allowed(connection: &Connection, id: i64, name: &str) -> Result<bool> {
    let is_it = |one: &Chosen| one.id == id && one.name == name && one.private_to_torbox;
    Ok(chosen(connection)?.iter().any(is_it))
}

fn chosen(connection: &Connection) -> Result<Vec<Chosen>> {
    Ok(settings::get(connection, TRACKERS)?.unwrap_or_default())
}

/// A site that was added again has another number, and its old one again if Prowlarr is
/// installed again. So a permission is withdrawn for all the numbers of this name.
fn withdraw(all: &mut [Chosen], name: &str) {
    all.iter_mut().filter(|one| one.name == name).for_each(|one| one.private_to_torbox = false);
}

/// For a backup that takes the place of the database. An administrator may have
/// withdrawn a permission since, and a private torrent on TorBox can cost its
/// owner their account for ever. So they give each one again.
pub fn take_permissions_back(t: &Transaction) -> Result<()> {
    let mut all = chosen(t)?;
    if all.iter().any(|one| one.private_to_torbox) {
        all.iter_mut().for_each(|one| one.private_to_torbox = false);
        settings::set(t, TRACKERS, &all)?;
        settings::set(t, TAKEN_BACK, &true)?;
    }
    Ok(())
}

impl From<Chosen> for Rule {
    fn from(chosen: Chosen) -> Self {
        Self { programs: chosen.programs, private_to_torbox: chosen.private_to_torbox }
    }
}

#[derive(Serialize)]
pub struct Shown {
    #[serde(flatten)]
    settings: Settings,
    /// Those that can be chosen.
    folders: Vec<Folder>,
    /// A restore took back every permission to send private torrents to TorBox,
    /// and nobody saved these settings since.
    permissions_taken_back: bool,
}

#[derive(Serialize)]
struct Folder {
    id: i64,
    library: String,
    path: String,
    /// The disk refuses the books that people ask for. All the rest works.
    read_only: bool,
}

/// Asks the disks, which may take a while.
async fn with_rights(mut shown: Shown) -> Result<Json<Shown>> {
    let asked = tokio::task::spawn_blocking(move || {
        for folder in &mut shown.folders {
            folder.read_only = !access::can_write(folder.path.as_ref());
        }
        Json(shown)
    });
    asked.await.map_err(|_| Error::Interrupted)
}

fn shown(connection: &Connection) -> Result<Shown> {
    let mut statement = connection.prepare_cached(
        "select library_folder.id, name, path from library_folder
         join library on library.id = library_id order by name, path",
    )?;
    let folders = statement.query_map([], |row| {
        let (id, library, path) = (row.get(0)?, row.get(1)?, row.get(2)?);
        Ok(Folder { id, library, path, read_only: false })
    })?;
    Ok(Shown {
        settings: read(connection)?,
        folders: folders.collect::<rusqlite::Result<_>>()?,
        permissions_taken_back: settings::get(connection, TAKEN_BACK)?.unwrap_or_default(),
    })
}

pub async fn show(AppState(app): AppState<App>) -> Result<Json<Shown>> {
    with_rights(app.db.read(shown).await?).await
}

/// What is left out goes back to its usual value.
pub async fn change(
    AppState(app): AppState<App>,
    Json(new): Json<Settings>,
) -> Result<Json<Shown>> {
    if !(1..=MAX_WAITING).contains(&new.max_waiting) {
        return Err(Error::BadRequest("a person may have 1 to 1000 requests that wait"));
    }
    if !(1..=MAX_STALLED_HOURS).contains(&new.stalled_hours) {
        return Err(Error::BadRequest("a download is given up after 1 to 720 hours"));
    }
    let shown = app
        .db
        .write(move |t| {
            settings::set(t, KEY, &new)?;
            settings::set(t, TAKEN_BACK, &false)?;
            let has_folder = folder(t)?.is_some();
            if new.folder.is_some() && !has_folder {
                return Err(Error::BadRequest("this folder is not in a library"));
            }
            // They waited for this choice, and for nothing else.
            let sql = "select id from request where state = 'stopped' and reason = 'no_folder'";
            let waiting = t.prepare(sql)?.query_map([], |row| row.get(0))?.collect::<Vec<_>>();
            for id in waiting.into_iter().filter(|_| has_folder) {
                flow::resume(t, id?)?;
            }
            shown(t)
        })
        .await?;
    app.jobs.wake();
    with_rights(shown).await
}

#[derive(Serialize)]
pub struct Tracker {
    id: i64,
    name: String,
    private: bool,
    enabled: bool,
    #[serde(flatten)]
    rule: Rule,
    /// Whether an administrator chose this rule.
    chosen: bool,
}

/// Those of Prowlarr now, with the rule of each.
pub async fn trackers(AppState(app): AppState<App>) -> Result<Json<Vec<Tracker>>> {
    let (indexers, chosen) = (prowlarr::indexers(&app).await?, app.db.read(chosen).await?);
    let tracker = |indexer: prowlarr::Indexer| {
        let rule = chosen.iter().find(|one| one.id == indexer.id && one.name == indexer.name);
        Tracker {
            chosen: rule.is_some(),
            rule: rule.cloned().map_or_else(|| Rule::usual(indexer.private), Rule::from),
            id: indexer.id,
            name: indexer.name,
            private: indexer.private,
            enabled: indexer.enabled,
        }
    };
    Ok(Json(indexers.into_iter().map(tracker).collect()))
}

pub async fn change_tracker(
    AppState(app): AppState<App>,
    Path(id): Path<i64>,
    Json(rule): Json<Rule>,
) -> Result<StatusCode> {
    if !matches!(rule.programs[..], [_] | [Program::Torbox, Program::Qbittorrent])
        && rule.programs != [Program::Qbittorrent, Program::Torbox]
    {
        return Err(Error::BadRequest("choose one program, or both in their order"));
    }
    // The name comes from Prowlarr: it proves which site this number is.
    let indexers = prowlarr::indexers(&app).await?;
    let indexer = indexers.into_iter().find(|one| one.id == id).ok_or(Error::NotFound)?;
    let Rule { programs, private_to_torbox } = rule;
    let new = Chosen { id, name: indexer.name, programs, private_to_torbox };
    app.db
        .write(move |t| {
            let mut all = chosen(t)?;
            all.retain(|one| one.id != id);
            if !new.private_to_torbox {
                withdraw(&mut all, &new.name);
            }
            if all.len() >= MAX_TRACKERS {
                return Err(Error::BadRequest("there are too many rules"));
            }
            all.push(new);
            settings::set(t, TRACKERS, &all)
        })
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Back to the usual rule. It works even if Prowlarr does not answer.
pub async fn forget_tracker(
    AppState(app): AppState<App>,
    Path(id): Path<i64>,
) -> Result<StatusCode> {
    app.db
        .write(move |t| {
            let mut all = chosen(t)?;
            let forgotten: Vec<Chosen> = all.extract_if(.., |one| one.id == id).collect();
            forgotten.iter().for_each(|one| withdraw(&mut all, &one.name));
            settings::set(t, TRACKERS, &all)
        })
        .await?;
    Ok(StatusCode::NO_CONTENT)
}
