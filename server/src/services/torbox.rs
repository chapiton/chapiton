//! TorBox downloads torrents on its own servers, then gives their files.
//!
//! The account may hold other downloads. Ours have a tag, and nothing without
//! it is ever changed.

use std::{
    collections::HashSet,
    future::Future,
    io,
    path::{Path, PathBuf},
    pin::pin,
    sync::Arc,
    time::{Duration, Instant},
};

use ::torbox::{
    apis::{
        self,
        configuration::Configuration,
        downloads_api::{GetDownloadListParams, get_download_list},
        queued_api::{
            ControlQueuedDownloadsParams, GetQueuedDownloadsParams, control_queued_downloads,
            get_queued_downloads,
        },
        torrents_api::{
            ControlTorrentParams, CreateTorrentParams, EditTorrentItemParams,
            GetTorrentCachedAvailabilityBatchParams, GetTorrentParams,
            RequestTorrentDownloadLinkParams, control_torrent, create_torrent, edit_torrent_item,
            get_torrent, get_torrent_cached_availability_batch, request_torrent_download_link,
        },
        user_api::{
            GetTokenFromDeviceCodeProcessParams, GetUserDataParams,
            StartDeviceCodeAuthorizationProcessParams, get_token_from_device_code_process,
            get_user_data, start_device_code_authorization_process,
        },
    },
    models::{
        CheckCached, ControlQueuedDownload, ControlTorrent, CreateTorrentResponseData,
        DeviceTokenSchema, EditTorrent, GetDownloadListResponseDataInner as Item,
        GetTorrentResponseData as Found,
    },
};
use axum::{Json, extract::State as AppState};
use reqwest::{
    Response, StatusCode, Url,
    header::{CONTENT_RANGE, RANGE},
};
use serde::Serialize;
use serde_json::Value;
use tokio::{
    fs::{self, OpenOptions},
    io::{AsyncWriteExt, BufWriter},
    sync::Semaphore,
    task::JoinSet,
};

use super::{
    Download, File, PrivateToTorbox, Problem, Removed, Said, Service, State, Torrent,
    download::all_apart,
    lost,
    prowlarr::Release,
    public::{self, MAX_REDIRECTIONS},
    settings::{Access, Secret, access, save_key},
    short,
    torrent::{self, Source, check_hash},
};
use crate::{
    Error, Result,
    accounts::{User, still_admin},
    app::App,
    jobs::{self, Stop, Task},
};

const SERVICE: Service = Service::Torbox;
const TAG: &str = "chapiton";
/// They are written in the address, which may not be too long.
const ITEMS_IN_A_CALL: usize = 100;
/// Downloads that are asked for at the same time.
const AT_ONCE: usize = 10;
/// Where to look for a torrent that was just sent.
const NEWEST: usize = 20;
/// More than this, in seconds, means that nobody knows.
const NEVER: f64 = 8_640_000.0;

/// Tries for one file without `USEFUL` more bytes.
const TRIES: u32 = 3;
/// Less than this in three tries, and a file would take for ever.
const USEFUL: u64 = 256 * 1024;
/// How long a file goes on after a job was told to stop.
const TICK: Duration = Duration::from_millis(200);
/// Written to the disk at once.
const PIECE: usize = 256 * 1024;
/// Starts the name of a file that is not whole. No file of a release has it.
const PARTIAL: &str = ".chapiton-";

const fn problem(problem: Problem) -> Error {
    Error::Outside(SERVICE, problem)
}

/// What TorBox said instead of an answer. Its long text is dropped: it may
/// repeat what was sent.
struct Refusal {
    status: Option<u16>,
    code: String,
}

impl From<Refusal> for Error {
    fn from(refusal: Refusal) -> Self {
        let kind = match (refusal.code.as_str(), refusal.status) {
            ("NO_AUTH" | "BAD_TOKEN" | "AUTH_ERROR", _) => Problem::Refused,
            ("PLAN_RESTRICTED_FEATURE" | "UPGRADE_REQUIRED", _) => Problem::Plan,
            ("ITEM_NOT_FOUND" | "NOT_OWNER", _) => Problem::Gone,
            ("BOZO_TORRENT" | "TOO_MUCH_DATA" | "DOWNLOAD_TOO_LARGE" | "ITEM_NOT_ALLOWED", _) => {
                Problem::BadRelease
            }
            // The queue is full.
            ("DIFF_ISSUE", _) | (_, Some(429 | 503)) => Problem::Busy,
            (_, Some(401)) => Problem::Refused,
            (_, None) if refusal.code.is_empty() => Problem::NoAnswer,
            _ => Problem::Failed,
        };
        let code = short(&refusal.code, 60);
        tracing::warn!(status = refusal.status, code, "TorBox refused a call");
        problem(kind)
    }
}

/// TorBox for one account.
struct Api {
    /// It holds the key: never print it.
    config: Configuration,
    patience: Duration,
}

impl Api {
    fn new(app: &App, key: Option<&Secret>) -> Result<Self> {
        let fixed = app.outside.fixed();
        // Their own client would be a second one, with its own certificates.
        let config = Configuration {
            base_path: fixed.torbox.clone(),
            user_agent: None,
            client: app.outside.client()?.into(),
            basic_auth: None,
            oauth_access_token: None,
            bearer_access_token: key.map(|key| key.reveal().to_owned()),
            api_key: None,
        };
        Ok(Self { config, patience: fixed.patience })
    }

    async fn of(app: &App) -> Result<Self> {
        Self::new(app, Some(&access(app, SERVICE).await?.key))
    }

    async fn send<T: Serialize, E>(
        &self,
        call: impl Future<Output = std::result::Result<T, apis::Error<E>>>,
    ) -> std::result::Result<T, Refusal> {
        match tokio::time::timeout(self.patience, ::torbox::send(call)).await {
            Ok(Ok(answer)) => Ok(answer),
            Ok(Err(error)) => {
                Err(Refusal { status: error.status, code: error.error.unwrap_or_default() })
            }
            Err(_) => Err(Refusal { status: None, code: String::new() }),
        }
    }

    /// The torrents with these ids, or without any the newest ones.
    async fn list(&self, ids: &[i64], limit: usize) -> Result<Vec<Item>> {
        let params = GetDownloadListParams {
            bypass_cache: Some(true),
            limit: Some(limit as i64),
            r#type: Some(vec!["torrent".to_owned()]),
            torrent_id: (!ids.is_empty()).then(|| ids.to_vec()),
            ..Default::default()
        };
        match self.send(get_download_list(&self.config, params)).await {
            Ok(answer) => Ok(answer.data.unwrap_or_default()),
            // An empty list is a refusal for them.
            Err(refusal) if refusal.code == "ITEM_NOT_FOUND" => Ok(Vec::new()),
            Err(refusal) => Err(refusal.into()),
        }
    }

    /// A torrent as it is now: a list may be some seconds late.
    async fn torrent(&self, id: i64, files: bool) -> Result<Found> {
        let params = GetTorrentParams { id, bypass_cache: Some(true), files: Some(files) };
        let answer = self.send(get_torrent(&self.config, params)).await?;
        answer.data.ok_or(problem(Problem::Gone))
    }

    /// Only this call says whether the files can be fetched.
    async fn whole(&self, id: i64, files: bool) -> Result<Option<Found>> {
        let ready = |torrent: &Found| {
            torrent.download_present == Some(true) && torrent.download_finished == Some(true)
        };
        Ok(Some(self.torrent(id, files).await?).filter(ready))
    }

    async fn delete(&self, id: i64) -> Result<()> {
        let control_torrent =
            ControlTorrent { operation: "delete".to_owned(), torrent_id: Some(id), all: None };
        let params = ControlTorrentParams { control_torrent };
        match self.send(self::control_torrent(&self.config, params)).await.map_err(Error::from) {
            Err(Error::Outside(_, Problem::Gone)) => Ok(()),
            answer => answer.map(|_| ()),
        }
    }

    /// What waits for a place in the account, or `None` if nobody knows.
    async fn queued(&self) -> Option<Vec<i64>> {
        let params = GetQueuedDownloadsParams {
            r#type: Some("torrent".to_owned()),
            bypass_cache: Some(true),
            ..Default::default()
        };
        let list = match self.send(get_queued_downloads(&self.config, params)).await {
            Ok(answer) => answer.data.flatten()?,
            Err(refusal) if refusal.code == "ITEM_NOT_FOUND" => return Some(Vec::new()),
            Err(_) => return None,
        };
        list.as_array()?.iter().map(|one| one["id"].as_i64()).collect()
    }

    async fn delete_queued(&self, id: i64) -> Result<()> {
        let control_queued_download = ControlQueuedDownload {
            operation: "delete".to_owned(),
            queued_id: Some(id),
            all: None,
        };
        let params = ControlQueuedDownloadsParams { control_queued_download };
        Ok(self.send(control_queued_downloads(&self.config, params)).await.map(|_| ())?)
    }

    async fn link(&self, torrent_id: i64, file_id: i64) -> Result<Url> {
        let params = RequestTorrentDownloadLinkParams {
            token: self.config.bearer_access_token.clone().unwrap_or_default(),
            torrent_id,
            file_id: Some(file_id),
            ..Default::default()
        };
        let answer = self.send(request_torrent_download_link(&self.config, params)).await?;
        let link = answer.data.and_then(|link| Url::parse(&link).ok());
        link.ok_or(problem(Problem::Failed))
    }
}

/// Our ids are theirs, written as text.
fn number(id: &str) -> Option<i64> {
    id.parse().ok().filter(|id| *id > 0)
}

fn is_ours(torrent: &Found) -> bool {
    torrent.tags.iter().flatten().any(|tag| tag.eq_ignore_ascii_case(TAG))
}

/// Gives nothing for the version: there is only one.
pub(super) async fn test(app: &App, access: &Access) -> Result<String> {
    let api = Api::new(app, Some(&access.key))?;
    let answer = api.send(get_user_data(&api.config, GetUserDataParams::default())).await?;
    match answer.data.and_then(|user| user.plan) {
        Some(0) => Err(problem(Problem::Plan)),
        Some(_) => Ok(String::new()),
        None => Err(problem(Problem::OtherProgram)),
    }
}

/// The info hashes of those of these releases that TorBox has already, so that
/// it gives them at once. It is not told about the private ones.
pub async fn ready(app: &App, releases: &[Release]) -> Result<HashSet<String>> {
    let public = releases.iter().filter(|release| !release.private);
    let hashes = public.filter_map(|release| release.info_hash.as_deref());
    let asked: HashSet<_> = hashes.filter_map(check_hash).collect();
    let mut ready = HashSet::new();
    if asked.is_empty() {
        return Ok(ready);
    }
    let api = Api::of(app).await?;
    for some in asked.iter().cloned().collect::<Vec<_>>().chunks(ITEMS_IN_A_CALL) {
        let params = GetTorrentCachedAvailabilityBatchParams {
            format: Some("object".to_owned()),
            list_files: Some(false),
            check_cached: Some(CheckCached { hashes: some.to_vec() }),
            ..Default::default()
        };
        let call = get_torrent_cached_availability_batch(&api.config, params);
        let found = match api.send(call).await {
            Ok(answer) => answer.data.flatten(),
            Err(refusal) if refusal.code == "ITEM_NOT_FOUND" => None,
            Err(refusal) => return Err(refusal.into()),
        };
        // By hash, but only for those that it has.
        if let Some(Value::Object(found)) = found {
            let found = found.into_iter().filter(|(_, value)| value.is_object());
            ready.extend(found.map(|(hash, _)| hash.to_lowercase()));
        }
    }
    ready.retain(|hash| asked.contains(hash));
    Ok(ready)
}

/// The order of their list: the date, then the number.
type Age = (Option<String>, Option<i64>);

/// What TorBox received from us, and has no tag. Nobody would ever remove it.
pub(super) enum Left {
    /// `before` is the newest torrent of the account when we sent this one.
    Torrent {
        id: i64,
        before: Option<Age>,
    },
    Queued(i64),
}

/// TorBox gives the same id for a torrent that the account already has. If it is
/// not newer than the others, a person added it, and it stays theirs.
fn is_new(created_at: &Option<String>, id: Option<i64>, before: &Option<Age>) -> bool {
    before.as_ref().is_none_or(|(date, number)| (created_at, id) > (date, *number))
}

pub(super) async fn add(app: &App, torrent: &Torrent, private: PrivateToTorbox) -> Result<String> {
    if torrent.is_private() && private == PrivateToTorbox::Refused {
        return Err(problem(Problem::PrivateTorrent));
    }
    // It goes on if the caller goes away: a torrent has no tag at first.
    let (app, torrent) = (app.clone(), torrent.clone());
    let work = tokio::spawn(async move { add_and_tag(&app, &torrent).await });
    work.await.map_err(|_| Error::Interrupted)?
}

async fn add_and_tag(app: &App, torrent: &Torrent) -> Result<String> {
    // One at a time: they share a file, and look at the newest torrent.
    let mut left = app.outside.0.torbox_left.lock().await;
    let api = Api::of(app).await?;
    take_back(&api, &mut left).await;
    let before = api.list(&[], 1).await?.pop().map(|item| (item.created_at, item.id));
    let queued = api.queued().await;
    let created = match create(app, &api, torrent).await {
        // It may have the torrent even so.
        Err(error @ Error::Outside(_, Problem::NoAnswer | Problem::Failed)) => {
            find(&api, torrent).await.ok_or(error)
        }
        created => created,
    }?;
    let Some(id) = created.torrent_id else {
        // All the places of the plan are taken. The queue of TorBox changes the
        // id later: we would lose it, so we come back instead. A person may have
        // put the same torrent there before: it stays theirs.
        let is_new = |id: &i64| queued.is_some_and(|queued| !queued.contains(id));
        left.extend(created.queued_id.filter(is_new).map(Left::Queued));
        take_back(&api, &mut left).await;
        return Err(problem(Problem::Busy));
    };
    // It still waits to be taken back: nobody may count on it.
    if left.iter().any(|left| matches!(left, Left::Torrent { id: other, .. } if *other == id)) {
        return Err(problem(Problem::Failed));
    }
    if let Err(error) = tag(&api, id, &before).await {
        left.push(Left::Torrent { id, before });
        take_back(&api, &mut left).await;
        return Err(error);
    }
    Ok(id.to_string())
}

async fn create(app: &App, api: &Api, torrent: &Torrent) -> Result<CreateTorrentResponseData> {
    let mut params = CreateTorrentParams { allow_zip: Some(false), ..Default::default() };
    let _on_disk = match &torrent.source {
        Source::Magnet(magnet) => {
            params.magnet = Some(magnet.clone());
            None
        }
        // Their function only takes a file of the disk.
        Source::File(content) => {
            let on_disk = OnDisk::write(app.data_dir.join("torbox.torrent"), content).await?;
            params.file = Some(on_disk.0.clone());
            Some(on_disk)
        }
    };
    let answer = api.send(create_torrent(&api.config, params)).await?;
    answer.data.ok_or(problem(Problem::Failed))
}

/// A torrent file, for as long as this value lives. It may hold what opens the
/// account of a person on a tracker.
struct OnDisk(PathBuf);

impl OnDisk {
    async fn write(path: PathBuf, content: &[u8]) -> Result<Self> {
        let on_disk = Self(path);
        torrent::write(&on_disk.0, content).await?;
        Ok(on_disk)
    }
}

impl Drop for OnDisk {
    fn drop(&mut self) {
        match std::fs::remove_file(&self.0) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                tracing::warn!(%error, "a torrent file stays on the disk");
            }
            _ => {}
        }
    }
}

/// The torrent that TorBox did not answer for, if it has it.
async fn find(api: &Api, torrent: &Torrent) -> Option<CreateTorrentResponseData> {
    let is_it = |item: &Item| {
        let hash = item.hash.as_deref().unwrap_or_default();
        torrent.hashes().iter().any(|known| known.eq_ignore_ascii_case(hash))
    };
    let item = api.list(&[], NEWEST).await.ok()?.into_iter().find(is_it)?;
    Some(CreateTorrentResponseData { torrent_id: item.id, ..Default::default() })
}

/// Makes a new torrent ours.
async fn tag(api: &Api, id: i64, before: &Option<Age>) -> Result<()> {
    let torrent = api.torrent(id, false).await?;
    if is_ours(&torrent) || !is_new(&torrent.created_at, torrent.id, before) {
        return Ok(());
    }
    let edit_torrent = EditTorrent {
        torrent_id: id,
        tags: Some(torrent.tags.into_iter().flatten().chain([TAG.to_owned()]).collect()),
        name: None,
        alternative_hashes: None,
        airlocked: None,
    };
    let params = EditTorrentItemParams { edit_torrent };
    api.send(edit_torrent_item(&api.config, params)).await?;
    Ok(())
}

/// Removes what has no tag. What cannot be removed now waits for the next time.
async fn take_back(api: &Api, left: &mut Vec<Left>) {
    for one in std::mem::take(left) {
        let result = match &one {
            Left::Queued(id) => api.delete_queued(*id).await,
            Left::Torrent { id, before } => match api.torrent(*id, false).await {
                Ok(torrent) if is_new(&torrent.created_at, torrent.id, before) => {
                    api.delete(*id).await
                }
                Ok(_) | Err(Error::Outside(_, Problem::Gone)) => Ok(()),
                Err(error) => Err(error),
            },
        };
        if result.is_err() {
            tracing::warn!("a torrent that nobody uses stays in the account of TorBox for now");
            left.push(one);
        }
    }
}

/// Several are asked for at the same time: one that TorBox says nothing about
/// takes as long as a program may take, and does not hold the others back.
pub(super) async fn states(app: &App, ids: &[String]) -> Result<Vec<Said>> {
    let api = Arc::new(Api::of(app).await?);
    let numbers: Vec<_> = ids.iter().filter_map(|id| number(id)).collect();
    let mut items = Vec::new();
    for some in numbers.chunks(ITEMS_IN_A_CALL) {
        items.extend(api.list(some, some.len()).await?);
    }
    let (mut asked, places) = (JoinSet::new(), Arc::new(Semaphore::new(AT_ONCE)));
    for (at, id) in ids.iter().enumerate() {
        let known = items.iter().find(|item| item.id.is_some() && item.id == number(id));
        let (api, id, known) = (Arc::clone(&api), id.clone(), known.cloned());
        let places = Arc::clone(&places);
        asked.spawn(async move {
            let _place = places.acquire_owned().await;
            (at, download(&api, &id, known).await)
        });
    }
    let mut answers = vec![Err(Problem::NoAnswer); ids.len()];
    while let Some(ended) = asked.join_next().await {
        let (at, download) = ended.map_err(|_| Error::Interrupted)?;
        answers[at] = match download {
            Err(Error::Outside(_, problem)) => Err(problem),
            download => Ok(download?),
        };
    }
    Ok(answers)
}

async fn download(api: &Api, id: &str, known: Option<Item>) -> Result<Download> {
    let item = match (known, number(id)) {
        (None, Some(number)) => look_again(api, number).await?,
        (known, _) => known,
    };
    match item {
        None => Ok(Download::gone(id)),
        Some(item) => describe(api, id, &item).await,
    }
}

/// A torrent that was just added may not be in the list yet: it is not gone.
async fn look_again(api: &Api, id: i64) -> Result<Option<Item>> {
    match api.torrent(id, false).await {
        Ok(found) => Ok(Some(Item {
            id: found.id,
            download_state: found.download_state,
            progress: found.progress,
            cached: found.cached,
            size: found.size,
            eta: found.eta,
            ..Default::default()
        })),
        Err(Error::Outside(_, Problem::Gone)) => Ok(None),
        Err(error) => Err(error),
    }
}

async fn describe(api: &Api, id: &str, item: &Item) -> Result<Download> {
    let progress = item.progress.unwrap_or(0.0);
    let mut state = state(item.download_state.as_deref().unwrap_or_default());
    // At the end it still has to copy the files: "completed" does not mean that
    // they are there.
    if progress >= 1.0 || item.cached == Some(true) {
        match api.whole(item.id.unwrap_or_default(), false).await {
            Ok(Some(_)) => state = State::Done,
            Ok(None) => {}
            Err(Error::Outside(_, Problem::Gone)) => return Ok(Download::gone(id)),
            Err(error) => return Err(error),
        }
    }
    let seconds = item.eta.filter(|eta| *eta > 0.0 && *eta < NEVER);
    Ok(Download {
        id: id.to_owned(),
        state,
        progress: Download::per_thousand(progress),
        size: item.size.unwrap_or(0).max(0),
        remaining_ms: seconds
            .filter(|_| state == State::Running)
            .map(|seconds| (seconds * 1000.0) as i64),
        folder: String::new(),
    })
}

/// Before the end. Their own words, and those of qBittorrent.
fn state(name: &str) -> State {
    let name = name.to_lowercase();
    let starts = |words: &[&str]| words.iter().any(|word| name.starts_with(word));
    if starts(&["failed", "error", "missingfiles"]) {
        State::Failed
    } else if starts(&["stalled", "paused", "stopped", "unknown"]) {
        State::Stuck
    } else if starts(&["queued"]) {
        State::Waiting
    } else {
        State::Running
    }
}

pub(super) async fn files(app: &App, id: &str) -> Result<Vec<File>> {
    let id = number(id).ok_or(problem(Problem::Gone))?;
    let torrent = Api::of(app).await?.whole(id, true).await?;
    let files = torrent.and_then(|torrent| torrent.files).unwrap_or_default();
    if files.iter().any(|file| file.infected == Some(true)) {
        return Err(problem(Problem::BadRelease));
    }
    let files = files.into_iter().map(|file| {
        Some(File { id: file.id?, path: file.name.unwrap_or_default(), size: file.size? })
    });
    files.collect::<Option<_>>().ok_or(problem(Problem::Failed))
}

pub(super) async fn remove(app: &App, id: &str) -> Result<Removed> {
    let Some(id) = number(id) else { return Ok(Removed::Nothing) };
    let api = Api::of(app).await?;
    match api.torrent(id, false).await {
        Ok(torrent) if is_ours(&torrent) => api.delete(id).await.map(|()| Removed::Done),
        Ok(_) | Err(Error::Outside(_, Problem::Gone)) => Ok(Removed::Nothing),
        Err(error) => Err(error),
    }
}

/// Brings files of a download, given by `Program::files`, into a folder that
/// nothing else writes in. After a failure, call it again: it goes on from what
/// is there. The progress of the job goes from 0 to 1000 during the call.
pub async fn fetch(app: &App, id: &str, files: &[File], folder: &Path, task: &Task) -> Result<()> {
    let torrent = number(id).ok_or(problem(Problem::Gone))?;
    // The names come from strangers, and the caller may have read them from
    // somewhere else since they were checked.
    if !all_apart(files) || files.iter().any(|file| file.path.starts_with(PARTIAL)) {
        return Err(problem(Problem::BadRelease));
    }
    let api = Api::of(app).await?;
    let total = files.iter().map(|file| file.size as u64).sum();
    let mut progress = Progress { app, task, total, before: 0, told: Instant::now() };
    for file in files {
        fetch_file(&api, torrent, file, folder, &mut progress).await?;
        progress.before += file.size as u64;
    }
    Ok(())
}

struct Progress<'a> {
    app: &'a App,
    task: &'a Task,
    total: u64,
    /// In the files that are whole.
    before: u64,
    told: Instant,
}

impl Progress<'_> {
    async fn tell(&mut self, length: u64) -> Result<()> {
        if self.told.elapsed() < Duration::from_secs(1) {
            return Ok(());
        }
        self.told = Instant::now();
        let progress = (self.before + length) * 1000 / self.total.max(1);
        jobs::report(self.app, self.task, progress as u16).await
    }
}

/// A file that is not whole yet.
struct Part {
    path: PathBuf,
    /// Its name while it may receive a page with an error. No other call goes on
    /// from there.
    doubtful: PathBuf,
    file: fs::File,
    length: u64,
    size: u64,
}

impl Part {
    async fn open(path: PathBuf, size: u64) -> Result<Self> {
        let doubtful = path.with_extension("doubtful");
        // The server may have been killed before it took its name back.
        let _ = fs::remove_file(&doubtful).await;
        let file = OpenOptions::new().create(true).append(true).open(&path).await?;
        let length = file.metadata().await?.len();
        let mut part = Self { path, doubtful, file, length, size };
        if length > size {
            part.empty().await?;
        }
        Ok(part)
    }

    async fn empty(&mut self) -> Result<()> {
        self.length = 0;
        Ok(self.file.set_len(0).await?)
    }
}

async fn fetch_file(
    api: &Api,
    torrent: i64,
    file: &File,
    folder: &Path,
    progress: &mut Progress<'_>,
) -> Result<()> {
    let stop = &progress.task.stop;
    stop.check()?;
    let path = folder.join(&file.path);
    let size = file.size as u64;
    if fs::metadata(&path).await.is_ok_and(|found| found.is_file() && found.len() == size) {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).await?;
    }
    let mut part = Part::open(folder.join(format!("{PARTIAL}{}", file.id)), size).await?;
    let (mut link, mut tries, mut longest) = (None, 0, part.length);
    while part.length < size {
        if tries == TRIES {
            return Err(problem(Problem::NoAnswer));
        }
        tries += 1;
        let address = match link.take() {
            Some(link) => link,
            None => unless_stopped(stop, api.link(torrent, file.id)).await??,
        };
        // A link works for some hours, then a new one is needed.
        if receive(&address, &mut part, progress).await? {
            link = Some(address);
        }
        if part.length >= longest + USEFUL {
            (longest, tries) = (part.length, 0);
        }
    }
    part.file.sync_all().await?;
    Ok(fs::rename(&part.path, &path).await?)
}

/// Adds to a file what comes from a link, until the end or a cut: its length
/// tells which one. Gives `false` if the link is of no use any more.
async fn receive(link: &Url, part: &mut Part, progress: &mut Progress<'_>) -> Result<bool> {
    let stop = &progress.task.stop;
    let answer = unless_stopped(stop, open(progress.app, link, part.length)).await?;
    let mut answer = match answer {
        Ok(answer) => answer,
        Err(Error::Outside(_, why)) if why.is_of_the_release() => return Err(problem(why)),
        Err(_) => return Ok(true),
    };
    match answer.status() {
        StatusCode::OK => part.empty().await?,
        StatusCode::PARTIAL_CONTENT => {}
        StatusCode::RANGE_NOT_SATISFIABLE => {
            part.empty().await?;
            return Ok(false);
        }
        status => {
            tracing::warn!(status = status.as_u16(), "a file of TorBox does not come");
            return Ok(false);
        }
    }
    if !is_the_rest(&answer, part) {
        tracing::warn!("a file of TorBox is not the announced one");
        part.empty().await?;
        return Ok(false);
    }
    // Else it may be a page with an error.
    let says_what_it_is =
        answer.status() == StatusCode::PARTIAL_CONTENT || answer.content_length().is_some();
    if !says_what_it_is {
        fs::rename(&part.path, &part.doubtful).await?;
    }
    let mut out = BufWriter::with_capacity(PIECE, &mut part.file);
    let end = loop {
        match unless_stopped(stop, answer.chunk()).await {
            Ok(Ok(Some(piece))) => {
                if part.length + piece.len() as u64 > part.size {
                    break Err(problem(Problem::Failed));
                }
                out.write_all(&piece).await?;
                part.length += piece.len() as u64;
                progress.tell(part.length).await?;
            }
            Ok(Ok(None)) => break Ok(true),
            Ok(Err(error)) => {
                lost(SERVICE, error);
                break Ok(true);
            }
            Err(stopped) => break Err(stopped),
        }
    };
    out.flush().await?;
    // What came before a cut is kept, and the next answer goes on from it: it must
    // be the start of the file.
    let is_the_start = says_what_it_is || part.length == part.size;
    let is_kept = is_the_start && !matches!(end, Err(Error::Outside(..)));
    if !is_kept {
        part.empty().await?;
    }
    if !says_what_it_is {
        fs::rename(&part.doubtful, &part.path).await?;
    }
    end.map(|is_good| is_good && is_kept)
}

/// Asks for a file from this byte on. The key does not go there.
async fn open(app: &App, link: &Url, start: u64) -> Result<Response> {
    let mut link = link.clone();
    for _ in 0..=MAX_REDIRECTIONS {
        let mut request = public::ask(app, SERVICE, &link)?;
        if start > 0 {
            request = request.header(RANGE, format!("bytes={start}-"));
        }
        let answer = request.send().await.map_err(|error| lost(SERVICE, error))?;
        if !answer.status().is_redirection() {
            return Ok(answer);
        }
        let next = public::next(answer.headers()).and_then(|next| link.join(next).ok());
        link = next.ok_or(problem(Problem::Failed))?;
    }
    Err(problem(Problem::Failed))
}

/// Whether an answer goes on exactly where the file stops, up to its end. A page
/// that says "error" with a success would be written in the middle of a book.
fn is_the_rest(answer: &Response, part: &Part) -> bool {
    let missing = part.size - part.length;
    let right_length = answer.content_length().is_none_or(|length| length == missing);
    let range = || {
        let range = answer.headers().get(CONTENT_RANGE)?.to_str().ok()?;
        let (start, rest) = range.strip_prefix("bytes ")?.split_once('-')?;
        let total = rest.split_once('/')?.1;
        let right_total = total == "*" || total.parse() == Ok(part.size);
        Some(start.parse() == Ok(part.length) && right_total)
    };
    right_length && (answer.status() == StatusCode::OK || range() == Some(true))
}

/// Waits for something, but not after the job is told to stop.
async fn unless_stopped<T>(stop: &Stop, work: impl Future<Output = T>) -> Result<T> {
    let mut work = pin!(work);
    loop {
        stop.check()?;
        if let Ok(done) = tokio::time::timeout(TICK, &mut work).await {
            return Ok(done);
        }
    }
}

/// A login that a person confirms on the site of TorBox, so that nobody copies a
/// key. Whoever knows this code receives the key: it stays here.
pub(super) struct Login {
    /// Anybody else who checks it would take the account of this person for their own.
    session: i64,
    code: Secret,
    until: Instant,
}

/// What the person needs to confirm the login.
#[derive(Serialize)]
pub(super) struct LoginPage {
    code: String,
    url: String,
    /// Between two questions about it.
    interval_ms: i64,
    remaining_ms: i64,
}

/// The last one who starts takes the place of the others.
pub(super) async fn start_login(
    AppState(app): AppState<App>,
    admin: User,
) -> Result<Json<LoginPage>> {
    let api = Api::new(&app, None)?;
    let params = StartDeviceCodeAuthorizationProcessParams { app: Some("Chapiton".to_owned()) };
    let call = start_device_code_authorization_process(&api.config, params);
    let data = api.send(call).await?.data.ok_or(problem(Problem::Failed))?;
    // It becomes a link of the page: nothing that would run there.
    let url = data.verification_url_complete.or(data.verification_url);
    let url = url.and_then(|url| Url::parse(&url).ok()).filter(|url| url.scheme() == "https");
    let (Some(device_code), Some(url)) = (data.device_code, url) else {
        return Err(problem(Problem::Failed));
    };
    let remaining = data.expires_in.unwrap_or(600.0).clamp(1.0, 3600.0);
    let until = Instant::now() + Duration::from_secs_f64(remaining);
    let login = Login { session: admin.session, code: Secret::new(device_code), until };
    let mut place = app.outside.0.torbox.lock().await;
    app.db.read(move |connection| still_admin(connection, admin.session)).await?;
    *place = Some(login);
    Ok(Json(LoginPage {
        code: short(&data.code.unwrap_or_default(), 40),
        url: url.into(),
        interval_ms: (data.interval.unwrap_or(5.0).clamp(1.0, 60.0) * 1000.0) as i64,
        remaining_ms: (remaining * 1000.0) as i64,
    }))
}

#[derive(Serialize)]
#[serde(rename_all = "lowercase", tag = "state")]
pub(super) enum LoginState {
    Waiting,
    /// The key is stored.
    Done,
    /// Or this person did not start one, or somebody else did since.
    Expired,
}

pub(super) async fn check_login(
    AppState(app): AppState<App>,
    admin: User,
) -> Result<Json<LoginState>> {
    let mut login = app.outside.0.torbox.lock().await;
    let is_theirs = |login: &&Login| login.session == admin.session && login.until > Instant::now();
    let Some(known) = login.as_ref().filter(is_theirs) else {
        return Ok(Json(LoginState::Expired));
    };
    let api = Api::new(&app, None)?;
    let device_token_schema = DeviceTokenSchema { device_code: known.code.reveal().to_owned() };
    let params = GetTokenFromDeviceCodeProcessParams { device_token_schema };
    let answer = api.send(get_token_from_device_code_process(&api.config, params)).await;
    match answer {
        Ok(answer) => {
            let key = answer.data.and_then(|data| data.access_token);
            let key = Secret::new(key.ok_or(problem(Problem::Failed))?);
            save_key(&app, admin, SERVICE, key).await?;
            *login = None;
            Ok(Json(LoginState::Done))
        }
        Err(refusal) => match refusal.code.as_str() {
            "DEVICE_CODE_NOT_USED" => Ok(Json(LoginState::Waiting)),
            "DEVICE_CODE_USED" | "ITEM_NOT_FOUND" => {
                *login = None;
                Ok(Json(LoginState::Expired))
            }
            _ => Err(refusal.into()),
        },
    }
}
