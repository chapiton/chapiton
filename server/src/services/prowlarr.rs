//! Prowlarr searches the sites that share books.

use std::{sync::Arc, time::Duration};

use axum::{Json, extract::State};
use reqwest::{RequestBuilder, StatusCode, Url, header::HeaderValue};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use tokio::{sync::Semaphore, task::JoinSet};

use super::{
    Answer, Link, Pause, Place, Problem, Service, Torrent, call,
    limits::{self, Limit},
    public::{self, MAX_REDIRECTIONS},
    settings::{Access, access, numbers},
    short,
    torrent::{check_hash, hex},
};
use crate::{Error, Result, app::App};

const SERVICE: Service = Service::Prowlarr;
/// The first version whose API we use.
const OLDEST: (u32, u32) = (1, 0);
/// How the sites number audiobooks.
const AUDIOBOOKS: &str = "3030";

/// For one indexer. Some of them answer through a program that solves a riddle
/// first, and take most of a minute.
pub const PATIENCE: Duration = Duration::from_secs(60);
/// Indexers that are asked at the same time.
const AT_ONCE: usize = 6;
/// Of one indexer.
const MAX_RELEASES: usize = 200;
const MAX_QUERY: usize = 200;
const MAX_TITLE: usize = 500;
const MAX_LINK: usize = 16 * 1024;

/// Something that can be downloaded. The way to get it is not sent to clients.
#[derive(Debug, Clone, Serialize)]
pub struct Release {
    /// Names it from one search to the next: the info hash, or a number made
    /// from its address when the indexer does not say it. It holds no secret.
    pub key: String,
    /// As a stranger wrote it.
    pub title: String,
    pub size: i64,
    pub indexer: String,
    pub indexer_id: i64,
    /// Like "fr-FR", and empty when unknown. "en-US" says little: Prowlarr also
    /// gives it to the sites that hold every language.
    pub site_language: String,
    /// Everything that is not known to be public is private.
    pub private: bool,
    pub freeleech: bool,
    /// `None` if the indexer does not say it.
    pub seeders: Option<i64>,
    pub age_days: i64,
    pub info_hash: Option<String>,
    #[serde(skip)]
    pub link: Link,
}

#[derive(Debug)]
pub struct Found {
    pub releases: Vec<Release>,
    /// Names of the indexers that failed or were too slow.
    pub silent: Vec<String>,
    /// Those that limit the account of the owner. Nobody asks them for now.
    pub limited: Vec<(Indexer, Pause)>,
    /// The numbers of those that gave no torrent since their last limit.
    pub failing: Vec<i64>,
    /// All of them, also those that nobody asked.
    pub listed: Vec<Indexer>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Indexer {
    pub id: i64,
    pub name: String,
    pub language: String,
    pub private: bool,
    pub enabled: bool,
}

/// As Prowlarr writes it, like the next one. The rest of it is not read: an
/// indexer also has its passwords there.
#[derive(Deserialize)]
#[serde(default, rename_all = "camelCase")]
#[derive(Default)]
struct RawIndexer {
    id: i64,
    name: Option<String>,
    language: Option<String>,
    enable: bool,
    protocol: String,
    privacy: String,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct RawRelease {
    guid: Option<String>,
    title: Option<String>,
    size: i64,
    age: i64,
    seeders: Option<i64>,
    protocol: String,
    info_hash: Option<String>,
    magnet_url: Option<String>,
    download_url: Option<String>,
    indexer_flags: Option<Vec<String>>,
}

fn request(app: &App, access: &Access, path: &str) -> Result<RequestBuilder> {
    let mut key = HeaderValue::from_str(access.key.reveal())
        .map_err(|_| Error::Outside(SERVICE, Problem::Refused))?;
    key.set_sensitive(true);
    let address = format!("{}/{path}", access.address);
    Ok(app.outside.client()?.get(address).header("x-api-key", key))
}

fn check(answer: &Answer) -> Result<()> {
    let problem = match answer.status {
        status if status.is_success() => return Ok(()),
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Problem::Refused,
        StatusCode::TOO_MANY_REQUESTS => Problem::Busy,
        StatusCode::NOT_FOUND => Problem::OtherProgram,
        status if status.is_redirection() => Problem::OtherProgram,
        _ => Problem::Failed,
    };
    Err(Error::Outside(SERVICE, problem))
}

async fn get<T: DeserializeOwned>(request: RequestBuilder, limit: Duration) -> Result<T> {
    let answer = call(SERVICE, request, limit).await?;
    check(&answer)?;
    answer.json()
}

/// Gives the version.
pub(super) async fn test(app: &App, access: &Access) -> Result<String> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Status {
        app_name: String,
        version: String,
    }
    let request = request(app, access, "api/v1/system/status")?;
    let status: Status = get(request, app.outside.fixed().patience).await?;
    // The programs of the same family answer in the same way.
    let version = numbers(&status.version).filter(|_| status.app_name == "Prowlarr");
    match version {
        None => Err(Error::Outside(SERVICE, Problem::OtherProgram)),
        Some(version) if version < OLDEST => Err(Error::Outside(SERVICE, Problem::TooOld)),
        Some(_) => Ok(short(&status.version, 40)),
    }
}

/// Those that give torrents.
pub async fn indexers(app: &App) -> Result<Vec<Indexer>> {
    read_indexers(app, &access(app, SERVICE).await?).await
}

async fn read_indexers(app: &App, access: &Access) -> Result<Vec<Indexer>> {
    let request = request(app, access, "api/v1/indexer")?;
    let all: Vec<RawIndexer> = get(request, app.outside.fixed().patience).await?;
    let torrents = all.into_iter().filter(|indexer| indexer.protocol == "torrent");
    Ok(torrents
        .map(|indexer| Indexer {
            id: indexer.id,
            name: short(&indexer.name.unwrap_or_default(), 100),
            language: short(&indexer.language.unwrap_or_default(), 20),
            private: indexer.privacy != "public",
            enabled: indexer.enable,
        })
        .collect())
}

pub(super) async fn indexers_page(State(app): State<App>) -> Result<Json<Vec<Indexer>>> {
    indexers(&app).await.map(Json)
}

/// Looks for audiobooks on every indexer. `patience` is for each of them.
///
/// Prowlarr answers once the slowest indexer has, so each one is asked apart:
/// one that sleeps only loses its own releases.
pub async fn search(app: &App, query: &str, patience: Duration) -> Result<Found> {
    let access = access(app, SERVICE).await?;
    let query = short(query, MAX_QUERY);
    if query.is_empty() {
        return Err(Error::BadRequest("nothing to look for"));
    }
    let places = Arc::new(Semaphore::new(AT_ONCE));
    let mut searches = JoinSet::new();
    let (listed, known) = (read_indexers(app, &access).await?, limits::all(app).await?);
    let indexers = listed.clone();
    let (releases, silent, limited) = (Vec::new(), Vec::new(), Vec::new());
    let failing = known.keys().copied().collect();
    let mut found = Found { releases, silent, limited, failing, listed };
    for indexer in indexers.into_iter().filter(|indexer| indexer.enabled) {
        let known = known.get(&indexer.id);
        if let Some(pause) = known.and_then(|known| known.pause(0)) {
            found.limited.push((indexer, pause));
            continue;
        }
        let before = known.map_or(0, |known| known.count);
        let request = request(app, &access, "api/v1/search")?.query(&[
            ("query", query.as_str()),
            ("type", "search"),
            ("categories", AUDIOBOOKS),
            ("indexerIds", &indexer.id.to_string()),
            ("limit", &MAX_RELEASES.to_string()),
        ]);
        let places = Arc::clone(&places);
        searches.spawn(async move {
            let _place = places.acquire_owned().await;
            (search_one(request, patience, &indexer).await, indexer, before)
        });
    }
    while let Some(search) = searches.join_next().await {
        match search.map_err(|_| Error::Interrupted)? {
            (Ok(Ok(releases)), ..) => found.releases.extend(releases),
            (Ok(Err(limit)), indexer, before) => {
                let pause = limits::add(app, indexer.id, before, limit).await?;
                found.limited.push((indexer, pause));
            }
            (Err(_), indexer, _) => found.silent.push(indexer.name),
        }
    }
    Ok(found)
}

async fn search_one(
    request: RequestBuilder,
    patience: Duration,
    indexer: &Indexer,
) -> Result<std::result::Result<Vec<Release>, Limit>> {
    let answer = call(SERVICE, request, patience).await?;
    if let Some(limit) = Limit::of(&answer, false) {
        return Ok(Err(limit));
    }
    check(&answer)?;
    let all = answer.json::<Vec<RawRelease>>()?.into_iter();
    Ok(Ok(all.filter_map(|raw| read_release(raw, indexer)).take(MAX_RELEASES).collect()))
}

/// `None` if there is no way to get it.
fn read_release(raw: RawRelease, indexer: &Indexer) -> Option<Release> {
    let title = short(&raw.title.unwrap_or_default(), MAX_TITLE);
    if raw.protocol != "torrent" || title.is_empty() {
        return None;
    }
    let addresses = [raw.magnet_url, raw.download_url];
    let addresses = || addresses.iter().flatten().filter(|address| address.len() <= MAX_LINK);
    // Either of the two may hold a magnet or an address of Prowlarr. A magnet
    // is better: nothing else has to be asked.
    let place = addresses()
        .find(|address| address.starts_with("magnet:"))
        .map(|magnet| Place::Magnet(magnet.clone()))
        .or_else(|| addresses().find_map(|address| read_place(address, indexer.id)))?;
    let link = Link { private: indexer.private, place };
    let info_hash = raw.info_hash.as_deref().and_then(check_hash).or_else(|| match &link.place {
        Place::Magnet(magnet) => {
            Some(Torrent::from_magnet(magnet, link.private)?.hash().to_owned())
        }
        Place::Prowlarr { .. } => None,
    });
    let key = info_hash.clone().unwrap_or_else(|| {
        // An address of a private site may hold a password: only its number.
        let address = raw.guid.as_deref().unwrap_or(&title);
        hex(&Sha256::digest(format!("{} {address}", indexer.id)))[..40].to_owned()
    });
    let free = |flags: Vec<String>| flags.iter().any(|flag| flag.eq_ignore_ascii_case("freeleech"));
    Some(Release {
        key,
        title,
        size: raw.size.max(0),
        indexer: indexer.name.clone(),
        indexer_id: indexer.id,
        site_language: indexer.language.clone(),
        private: indexer.private,
        freeleech: raw.indexer_flags.is_some_and(free),
        seeders: raw.seeders.map(|seeders| seeders.max(0)),
        age_days: raw.age.max(0),
        info_hash,
        link,
    })
}

/// Keeps what Prowlarr needs, and not its key, which is in the address too.
fn read_place(address: &str, indexer: i64) -> Option<Place> {
    let url = Url::parse(address).ok()?;
    let part = |wanted: &str| {
        let mut parts = url.query_pairs();
        parts.find(|(name, _)| name == wanted).map(|(_, value)| value.into_owned())
    };
    Some(Place::Prowlarr { indexer, link: part("link")?, file: part("file")? })
}

/// Of what nobody can use.
const BAD: Error = Error::Outside(SERVICE, Problem::BadRelease);

/// Gets the torrent of a release, unless its site limits the account of the owner.
/// After such a pause it waits this much longer, in milliseconds: others ask first.
pub async fn torrent(
    app: &App,
    link: &Link,
    later: i64,
) -> Result<std::result::Result<Torrent, Pause>> {
    let (indexer, query) = match &link.place {
        Place::Magnet(magnet) => {
            return Torrent::from_magnet(magnet, link.private).ok_or(BAD).map(Ok);
        }
        Place::Prowlarr { indexer, link, file } => (*indexer, [("link", link), ("file", file)]),
    };
    let access = access(app, SERVICE).await?;
    let request = request(app, &access, &format!("{indexer}/download"))?.query(&query);
    let before = match limits::begin(app, indexer, later).await? {
        Ok(before) => before,
        Err(pause) => return Ok(Err(pause)),
    };
    match fetch(app, &access, request, link.private).await? {
        Ok(torrent) => {
            limits::end(app, indexer, before).await?;
            Ok(Ok(torrent))
        }
        Err(limit) => limits::add(app, indexer, before, limit).await.map(Err),
    }
}

async fn fetch(
    app: &App,
    access: &Access,
    mut request: RequestBuilder,
    private: bool,
) -> Result<std::result::Result<Torrent, Limit>> {
    let mut here = Url::parse(&access.address).map_err(|_| BAD)?;
    for hop in 0..=MAX_REDIRECTIONS {
        let answer = call(SERVICE, request, PATIENCE).await?;
        if let Some(limit) = Limit::of(&answer, hop > 0) {
            return Ok(Err(limit));
        }
        if matches!(answer.status, StatusCode::NOT_FOUND | StatusCode::GONE) {
            return Err(BAD);
        }
        if !answer.status.is_redirection() {
            check(&answer)?;
            return Torrent::from_file(answer.body, private).ok_or(BAD).map(Ok);
        }
        // Prowlarr sends to a magnet, or to the site itself for some indexers.
        let next = public::next(&answer.headers).ok_or(BAD)?;
        if next.starts_with("magnet:") {
            return Torrent::from_magnet(next, private).ok_or(BAD).map(Ok);
        }
        here = here.join(next).map_err(|_| BAD)?;
        request = public::ask(app, SERVICE, &here)?;
    }
    Err(BAD)
}
