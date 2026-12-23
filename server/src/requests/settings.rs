//! What an administrator chose for the requests.

use std::collections::BTreeMap;

use axum::{Json, extract::State as AppState, http::StatusCode};
use rusqlite::{Connection, Transaction};
use serde::{Deserialize, Serialize};

use super::{
    State, flow,
    sites::{self, Site},
};
use crate::{
    Error, Result, access,
    accounts::{User, still_admin},
    app::App,
    services::{
        Program,
        prowlarr::{self, Indexer},
    },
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

/// The rule of one tracker, which is its name: another Prowlarr gives its number to
/// another site, which nobody chose. The number is the last one that it had.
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
pub async fn rule(app: &App, name: &str, private: bool) -> Result<Rule> {
    let chosen = app.db.read(chosen).await?;
    Ok(rule_of(&chosen, name).unwrap_or_else(|| Rule::usual(private)))
}

/// There was one for each number of a name before. All of them must allow it.
fn rule_of(chosen: &[Chosen], name: &str) -> Option<Rule> {
    let rules = chosen.iter().filter(|one| one.name == name).cloned().map(Rule::from);
    rules.reduce(|one, next| Rule {
        private_to_torbox: one.private_to_torbox && next.private_to_torbox,
        ..next
    })
}

/// Leaves the trackers whose private torrents TorBox may not have.
pub fn keep_those_that_refuse(connection: &Connection, names: &mut Vec<String>) -> Result<()> {
    let chosen = chosen(connection)?;
    names.retain(|name| !rule_of(&chosen, name).is_some_and(|rule| rule.private_to_torbox));
    Ok(())
}

fn chosen(connection: &Connection) -> Result<Vec<Chosen>> {
    Ok(settings::get(connection, TRACKERS)?.unwrap_or_default())
}

/// With the last number of each site, a "no" finds the names that it had before.
pub fn follow(t: &Transaction, listed: &[Indexer]) -> Result<()> {
    let (mut all, mut has_moved) = (chosen(t)?, false);
    for one in &mut all {
        let site = listed.iter().find(|site| site.name == one.name && site.id != one.id);
        if let Some(site) = site {
            (one.id, has_moved) = (site.id, true);
        }
    }
    if has_moved { settings::set(t, TRACKERS, &all) } else { Ok(()) }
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
    /// The last one that is known, if it is gone.
    id: i64,
    /// Which one it is.
    name: String,
    private: bool,
    enabled: bool,
    #[serde(flatten)]
    rule: Rule,
    /// Whether an administrator chose this rule.
    chosen: bool,
    /// Prowlarr has no such name any more. Its private torrents are still its own.
    gone: bool,
    /// The one that has the number of a gone one now: it may be its new name.
    same_number: Option<String>,
}

/// Those of Prowlarr now, then those that are gone, with the rule of each.
pub async fn trackers(AppState(app): AppState<App>) -> Result<Json<Vec<Tracker>>> {
    let listed = prowlarr::indexers(&app).await?;
    let work = move |connection: &Connection| {
        let (chosen, gone) = (chosen(connection)?, gone(connection, &listed)?);
        let tracker = |id, name: String, private, enabled| {
            let rule = rule_of(&chosen, &name);
            Tracker {
                chosen: rule.is_some(),
                rule: rule.unwrap_or_else(|| Rule::usual(private)),
                gone: false,
                same_number: None,
                id,
                name,
                private,
                enabled,
            }
        };
        let gone = gone.into_values().map(|Site { id, name, private }| {
            let same_number = listed.iter().find(|one| one.id == id).map(|one| one.name.clone());
            Tracker { gone: true, same_number, ..tracker(id, name, private, false) }
        });
        let all =
            listed.iter().map(|one| tracker(one.id, one.name.clone(), one.private, one.enabled));
        Ok(all.chain(gone).collect())
    };
    app.db.read(work).await.map(Json)
}

/// The names that are not in Prowlarr and that count all the same: they have a private
/// torrent, or a rule.
fn gone(connection: &Connection, listed: &[Indexer]) -> Result<BTreeMap<String, Site>> {
    let sites = sites::private(connection)?.into_iter().map(|site| (site.name.clone(), site));
    let mut gone: BTreeMap<_, _> = sites.collect();
    for Chosen { id, name, .. } in chosen(connection)? {
        gone.entry(name.clone()).or_insert(Site { id, name, private: false }).id = id;
    }
    gone.retain(|name, _| !listed.iter().any(|one| one.name == *name));
    Ok(gone)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    name: String,
    /// The usual one if there is none.
    rule: Option<Rule>,
}

/// The name is not in the address: it may hold anything, such as a slash, and what
/// stands before the server may read the address in its own way.
pub async fn change_tracker(
    AppState(app): AppState<App>,
    admin: User,
    Json(Change { name, rule }): Json<Change>,
) -> Result<StatusCode> {
    if let Some(Rule { programs, .. }) = &rule
        && !matches!(programs[..], [_] | [Program::Torbox, Program::Qbittorrent])
        && *programs != [Program::Qbittorrent, Program::Torbox]
    {
        return Err(Error::BadRequest("choose one program, or both in their order"));
    }
    let (listed, unknown) = match prowlarr::indexers(&app).await {
        // What was allowed is taken back even if Prowlarr does not answer. But only
        // Prowlarr knows whether a name that is new here is the new one of a site.
        Err(error) if rule.is_none() => (Vec::new(), error),
        listed => (listed?, Error::NotFound),
    };
    app.db
        .write(move |t| {
            // Prowlarr may have taken a minute.
            still_admin(t, admin.session)?;
            let id = listed.iter().find(|one| one.name == name).map(|one| one.id);
            let id = id.or(gone(t, &listed)?.get(&name).map(|site| site.id));
            let id = id.ok_or(unknown)?;
            let mut all = chosen(t)?;
            let mut ids = vec![id];
            ids.extend(all.extract_if(.., |one| one.name == name).map(|one| one.id));
            if !rule.as_ref().is_some_and(|rule| rule.private_to_torbox) {
                // It may have had another name, and what it had then is still its own.
                let is_there = |name: &str| listed.iter().any(|one| one.name == name);
                let before = all.iter_mut().filter(|one| ids.contains(&one.id));
                before
                    .filter(|one| !is_there(&one.name))
                    .for_each(|one| one.private_to_torbox = false);
            }
            if let Some(Rule { programs, private_to_torbox }) = rule {
                if all.len() >= MAX_TRACKERS {
                    return Err(Error::BadRequest("there are too many rules"));
                }
                all.push(Chosen { id, name, programs, private_to_torbox });
            }
            settings::set(t, TRACKERS, &all)
        })
        .await?;
    Ok(StatusCode::NO_CONTENT)
}
