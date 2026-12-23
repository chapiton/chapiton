//! qBittorrent downloads torrents, and may hold many others that are not ours.
//! What Chapiton adds has a category of its own. Nothing else is ever changed.

use reqwest::{
    Method, RequestBuilder, StatusCode,
    header::{AUTHORIZATION, COOKIE, HeaderName, HeaderValue, SET_COOKIE},
    multipart::{Form, Part},
};
use serde::{Deserialize, de::DeserializeOwned};

use super::{
    Answer, Download, File, Problem, Removed, Said, Service, State, Torrent, call,
    settings::{Access, access, numbers},
    short,
    torrent::{Source, check_hash},
};
use crate::{Error, Result, app::App};

const SERVICE: Service = Service::Qbittorrent;
const CATEGORY: &str = "chapiton";
/// Of the web API: the one of qBittorrent 4.3.3.
const OLDEST: (u32, u32) = (2, 8);
/// Each one may take several kilobytes: it repeats all its trackers.
const ROWS_IN_A_CALL: usize = 200;
const MAX_CALLS: usize = 500;
/// How many times to start a list again.
const MAX_MOVES: usize = 20;
/// "Nobody knows", in seconds.
const NEVER: i64 = 8_640_000;
/// How many times to look for a torrent that was just added.
const LOOKS: u32 = 10;
/// Of the path that it gives.
const MAX_FOLDER: usize = 1000;

const fn problem(problem: Problem) -> Error {
    Error::Outside(SERVICE, problem)
}

/// What qBittorrent gave for the password.
#[derive(Default)]
pub(super) struct Session {
    access: Access,
    cookie: Option<HeaderValue>,
    /// This password was refused. After five tries it bans the server for an
    /// hour, so nothing tries it again by itself.
    refused: bool,
}

/// After a change made by an administrator.
pub(super) async fn forget(app: &App) {
    *app.outside.0.qbittorrent.lock().await = Session::default();
}

fn request(app: &App, access: &Access, method: Method, path: &str) -> Result<RequestBuilder> {
    let address = format!("{}/api/v2/{path}", access.address);
    Ok(app.outside.client()?.request(method, address))
}

async fn sign_in(app: &App, access: &Access) -> Result<HeaderValue> {
    let form = [("username", access.username.as_str()), ("password", access.password.reveal())];
    let request = request(app, access, Method::POST, "auth/login")?.form(&form);
    let answer = call(SERVICE, request, app.outside.fixed().patience).await?;
    // Before version 5.2 a wrong password is a success that says "Fails.".
    match (answer.status, answer.text()) {
        (StatusCode::NO_CONTENT, _) | (StatusCode::OK, "Ok.") => {}
        (StatusCode::UNAUTHORIZED, _) | (StatusCode::OK, "Fails.") => {
            return Err(problem(Problem::Refused));
        }
        (StatusCode::FORBIDDEN, _) => return Err(problem(Problem::Busy)),
        (status, _) if status.is_server_error() => return Err(problem(Problem::Failed)),
        _ => return Err(problem(Problem::OtherProgram)),
    }
    // Its name changes with the version and the port.
    let cookies = answer.headers.get_all(SET_COOKIE).iter();
    let cookies = cookies.filter_map(|cookie| cookie.to_str().ok()?.split(';').next());
    let cookies = cookies.collect::<Vec<_>>().join("; ");
    let cookie = HeaderValue::from_str(&cookies).ok().filter(|cookie| !cookie.is_empty());
    let mut cookie = cookie.ok_or(problem(Problem::OtherProgram))?;
    cookie.set_sensitive(true);
    Ok(cookie)
}

/// What proves who we are. `over` is the one that was just refused.
async fn pass(
    app: &App,
    access: &Access,
    over: Option<&HeaderValue>,
) -> Result<(HeaderName, HeaderValue)> {
    if !access.key.is_empty() {
        let key = format!("Bearer {}", access.key.reveal());
        let mut key = HeaderValue::from_str(&key).map_err(|_| problem(Problem::Refused))?;
        key.set_sensitive(true);
        return Ok((AUTHORIZATION, key));
    }
    // Held during the call: several requests at once sign in only once.
    let mut session = app.outside.0.qbittorrent.lock().await;
    if session.access != *access {
        *session = Session { access: access.clone(), ..Session::default() };
    }
    if session.refused {
        return Err(problem(Problem::Refused));
    }
    if let Some(cookie) = session.cookie.as_ref().filter(|cookie| Some(*cookie) != over) {
        return Ok((COOKIE, cookie.clone()));
    }
    session.cookie = None;
    let cookie = sign_in(app, access).await;
    session.refused = matches!(cookie, Err(Error::Outside(_, Problem::Refused)));
    let cookie = cookie?;
    session.cookie = Some(cookie.clone());
    Ok((COOKIE, cookie))
}

/// Asks something, and signs in again, once, when the session is over.
async fn ask(
    app: &App,
    access: &Access,
    method: Method,
    path: &str,
    fill: impl Fn(RequestBuilder) -> Result<RequestBuilder>,
) -> Result<Answer> {
    let mut over = None;
    loop {
        let (name, value) = pass(app, access, over.as_ref()).await?;
        let request = request(app, access, method.clone(), path)?.header(&name, &value);
        let answer = call(SERVICE, fill(request)?, app.outside.fixed().patience).await?;
        if !matches!(answer.status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) {
            return Ok(answer);
        }
        if name == AUTHORIZATION || over.is_some() {
            return Err(problem(Problem::Refused));
        }
        over = Some(value);
    }
}

fn check(answer: Answer) -> Result<Answer> {
    match answer.status {
        status if status.is_success() => Ok(answer),
        status if status.is_server_error() => Err(problem(Problem::Failed)),
        StatusCode::TOO_MANY_REQUESTS => Err(problem(Problem::Busy)),
        _ => Err(problem(Problem::OtherProgram)),
    }
}

async fn read<T: DeserializeOwned>(app: &App, path: &str, query: &[(&str, &str)]) -> Result<T> {
    let access = access(app, SERVICE).await?;
    check(ask(app, &access, Method::GET, path, |request| Ok(request.query(query))).await?)?.json()
}

/// Gives the version. An administrator asks for it: this password is tried even
/// if it was refused before.
pub(super) async fn test(app: &App, access: &Access) -> Result<String> {
    forget(app).await;
    let text = async |path| check(ask(app, access, Method::GET, path, Ok).await?);
    let api = text("app/webapiVersion").await?;
    match numbers(api.text()) {
        None => return Err(problem(Problem::OtherProgram)),
        Some(version) if version < OLDEST => return Err(problem(Problem::TooOld)),
        Some(_) => {}
    }
    Ok(short(text("app/version").await?.text(), 40))
}

/// A torrent, as qBittorrent describes it.
#[derive(Deserialize)]
struct Row {
    hash: String,
    infohash_v1: Option<String>,
    infohash_v2: Option<String>,
    category: String,
    state: String,
    progress: Option<f64>,
    size: i64,
    eta: i64,
    save_path: String,
    /// Its one file, or the folder that has the name of the torrent.
    content_path: Option<String>,
}

impl Row {
    /// A torrent with two hashes that was added by the first one takes the second
    /// one as its `hash`, once it knows it.
    fn is_one_of(&self, hashes: &[String]) -> bool {
        let second = self.infohash_v2.as_deref().and_then(|hash| hash.get(..40));
        let own = [Some(self.hash.as_str()), self.infohash_v1.as_deref(), second];
        let known = |own: &str| hashes.iter().any(|hash| hash.eq_ignore_ascii_case(own));
        own.into_iter().flatten().any(known)
    }
}

/// The hashes in an id of ours. Nothing else is accepted: for qBittorrent "all"
/// is every torrent, and so is an empty list.
fn hashes_of(id: &str) -> Vec<String> {
    let hashes: Option<Vec<_>> = id.split('-').map(check_hash).collect();
    hashes.filter(|hashes| hashes.len() <= 2).unwrap_or_default()
}

/// Every torrent, or those of a category. One that is there from the start to
/// the end is never missing. `None` if torrents always come or go meanwhile.
async fn list(app: &App, category: Option<&str>) -> Result<Option<Vec<Row>>> {
    let (mut all, mut moves) = (Vec::<Row>::new(), 0);
    for _ in 0..MAX_CALLS {
        // Without a sort, a new torrent may change the place of all the others.
        // With it they only shift, and the last one that we know tells it: each
        // page starts with the end of the one before.
        let last = all.pop();
        let (limit, offset) = (ROWS_IN_A_CALL.to_string(), all.len().to_string());
        let mut query = vec![("sort", "hash"), ("limit", &limit), ("offset", &offset)];
        query.extend(category.map(|category| ("category", category)));
        let rows: Vec<Row> = read(app, "torrents/info", &query).await?;
        if last.is_some_and(|last| rows.first().is_none_or(|row| row.hash != last.hash)) {
            moves += 1;
            if moves == MAX_MOVES {
                break;
            }
            all.clear();
            continue;
        }
        let is_last = rows.len() < ROWS_IN_A_CALL;
        all.extend(rows);
        if is_last {
            return Ok(Some(all));
        }
    }
    Ok(None)
}

async fn ours(app: &App) -> Result<Vec<Row>> {
    let mut rows = list(app, Some(CATEGORY)).await?.ok_or(problem(Problem::Failed))?;
    // It must not matter whether the program understood the question. We send the
    // hash back later on, and "all" is every torrent.
    rows.retain(|row| row.category == CATEGORY && check_hash(&row.hash).is_some());
    Ok(rows)
}

pub(super) async fn states(app: &App, ids: &[String]) -> Result<Vec<Said>> {
    let rows = ours(app).await?;
    let download = |id: &String| {
        let hashes = hashes_of(id);
        let row = rows.iter().find(|row| row.is_one_of(&hashes));
        Ok(row.map_or_else(|| Download::gone(id), |row| describe(id, row)))
    };
    Ok(ids.iter().map(download).collect())
}

fn describe(id: &str, row: &Row) -> Download {
    let state = state(&row.state);
    let known = state == State::Running && (0..NEVER).contains(&row.eta);
    Download {
        id: id.to_owned(),
        state,
        progress: Download::per_thousand(row.progress.unwrap_or(0.0)),
        size: row.size.max(0),
        remaining_ms: known.then_some(row.eta * 1000),
        folder: row.save_path.clone(),
    }
}

/// "UP" comes after the end: it only gives to others by then.
fn state(name: &str) -> State {
    match name {
        "error" | "missingFiles" => State::Failed,
        "uploading" | "pausedUP" | "stoppedUP" | "queuedUP" | "stalledUP" | "forcedUP" => {
            State::Done
        }
        "queuedDL" => State::Waiting,
        "stalledDL" | "pausedDL" | "stoppedDL" | "unknown" => State::Stuck,
        // It downloads, or checks and moves files, which must not be read yet.
        _ => State::Running,
    }
}

pub(super) fn id_of(torrent: &Torrent) -> String {
    torrent.hashes().join("-")
}

pub(super) async fn add(app: &App, torrent: &Torrent) -> Result<String> {
    let id = id_of(torrent);
    let all = list(app, None).await?.ok_or(problem(Problem::Failed))?;
    let same: Vec<_> = all.iter().filter(|row| row.is_one_of(torrent.hashes())).collect();
    if !same.is_empty() {
        // With another category it belongs to somebody: adding it again would
        // change it.
        let is_ours = same.iter().all(|row| row.category == CATEGORY);
        return if is_ours { Ok(id) } else { Err(problem(Problem::Taken)) };
    }
    let access = access(app, SERVICE).await?;
    let folder = own_folder(app, &access, torrent).await?;
    let fill = |request: RequestBuilder| Ok(request.multipart(form(torrent, &folder)?));
    let answer = ask(app, &access, Method::POST, "torrents/add", fill).await?;
    let refused = matches!(answer.status.as_u16(), 409 | 415) || answer.text() == "Fails.";
    if !refused {
        check(answer)?;
    }
    // It answers before the torrent is in its list.
    for look in 0..LOOKS {
        if ours(app).await?.iter().any(|row| row.is_one_of(torrent.hashes())) {
            return Ok(id);
        }
        // A refusal may only mean that another call added it just before.
        if refused {
            return Err(problem(Problem::BadRelease));
        }
        tokio::time::sleep(app.outside.fixed().patience / 60 * look.min(2)).await;
    }
    Err(problem(Problem::Failed))
}

/// Where the files of this torrent go, and no others: two releases may have the
/// same names, and the usual folder holds what other torrents still give.
///
/// It is a path of the machine of qBittorrent. "/" works on every system there.
async fn own_folder(app: &App, access: &Access, torrent: &Torrent) -> Result<String> {
    let usual = check(ask(app, access, Method::GET, "app/defaultSavePath", Ok).await?)?;
    let usual = usual.text();
    if usual.is_empty() || usual.len() > MAX_FOLDER || usual.contains(char::is_control) {
        return Err(problem(Problem::OtherProgram));
    }
    Ok(format!("{}/{CATEGORY}/{}", usual.trim_end_matches(['/', '\\']), torrent.hash()))
}

fn is_own_folder(folder: &str, hashes: &[String]) -> bool {
    let mut parts = folder.trim_end_matches(['/', '\\']).rsplit(['/', '\\']);
    let last = parts.next().unwrap_or_default();
    hashes.iter().any(|hash| hash.eq_ignore_ascii_case(last)) && parts.next() == Some(CATEGORY)
}

fn form(torrent: &Torrent, folder: &str) -> Result<Form> {
    // "paused" is the name of "stopped" before version 5.
    let form = Form::new().text("category", CATEGORY).text("stopped", "false");
    let form = form.text("paused", "false").text("savepath", folder.to_owned());
    // With either of them the settings of the person choose another folder.
    let form = form.text("autoTMM", "false").text("useDownloadPath", "false");
    Ok(match &torrent.source {
        Source::Magnet(magnet) => form.text("urls", magnet.clone()),
        Source::File(file) => {
            let part = Part::stream_with_length(file.clone(), file.len() as u64);
            let part = part.file_name("release.torrent").mime_str("application/x-bittorrent")?;
            form.part("torrents", part)
        }
    })
}

pub(super) async fn files(app: &App, id: &str) -> Result<Vec<File>> {
    #[derive(Deserialize)]
    struct Raw {
        index: Option<i64>,
        name: String,
        size: i64,
        priority: Option<i64>,
    }
    let (rows, hashes) = (ours(app).await?, hashes_of(id));
    let row = rows.iter().find(|row| row.is_one_of(&hashes)).ok_or(problem(Problem::Gone))?;
    let files: Vec<Raw> = read(app, "torrents/files", &[("hash", &row.hash)]).await?;
    let files = files.into_iter().enumerate();
    // Somebody chose not to download those of priority 0.
    let files = files.filter(|(_, file)| file.priority != Some(0));
    let file = |(at, raw): (usize, Raw)| {
        let id = raw.index.unwrap_or(at as i64);
        File { id, path: raw.name, size: raw.size }
    };
    Ok(files.map(file).collect())
}

pub(super) async fn remove(app: &App, id: &str, with_files: bool) -> Result<Removed> {
    let hashes = hashes_of(id);
    let mut rows = ours(app).await?;
    rows.retain(|row| row.is_one_of(&hashes));
    let access = access(app, SERVICE).await?;
    let mut removed = Removed::Nothing;
    for row in &rows {
        // Chapiton adds nothing elsewhere: it was there before, in our category by
        // mistake, or somebody moved it. It is theirs now.
        if !is_own_folder(&row.save_path, &hashes) {
            tracing::warn!("a torrent outside of its own folder stays in qBittorrent");
            removed = Removed::FilesKept(row.save_path.clone());
            continue;
        }
        let is_alone = with_files && is_alone(app, row).await?;
        let form = [("hashes", row.hash.as_str()), ("deleteFiles", &is_alone.to_string())];
        let fill = |request: RequestBuilder| Ok(request.form(&form));
        check(ask(app, &access, Method::POST, "torrents/delete", fill).await?)?;
        if with_files && !is_alone {
            tracing::warn!("the files of a removed torrent stay: something else may need them");
            removed = Removed::FilesKept(row.save_path.clone());
        } else if removed == Removed::Nothing {
            removed = Removed::Done;
        }
    }
    Ok(removed)
}

/// Whether the files in the own folder of a torrent serve nobody else. Somebody
/// may give the same files to another site. In doubt they do.
async fn is_alone(app: &App, row: &Row) -> Result<bool> {
    // One list may miss a torrent that takes its second number while another one
    // leaves: the end of each page is where it should be. Two lists that are the
    // same prove that nothing moved.
    let (Some(first), Some(second)) = (places(app).await?, places(app).await?) else {
        return Ok(false);
    };
    let folder = path(&row.save_path);
    // A torrent that was made of our folder is one level above it, like all those
    // of the usual folder: only its content tells it.
    let is_near = |(hash, place, content): &(String, String, String)| {
        let (place, content) = (path(place), path(content));
        let holds_ours = content != place && content != "/" && folder.starts_with(&content);
        *hash != row.hash
            && (place.starts_with(&folder) || content.starts_with(&folder) || holds_ours)
    };
    if first != second || second.iter().any(is_near) {
        return Ok(false);
    }
    for (hash, place, content) in &second {
        let is_above = path(content) == path(place) && folder.starts_with(&path(place));
        if *hash != row.hash && is_above && may_hold(app, hash, place, &folder).await {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Whether a torrent has files in this folder. One without a folder of its own
/// only says that they are somewhere below its place.
async fn may_hold(app: &App, hash: &str, place: &str, folder: &str) -> bool {
    #[derive(Deserialize)]
    struct Raw {
        name: String,
    }
    let files: Result<Vec<Raw>> = read(app, "torrents/files", &[("hash", hash)]).await;
    let is_inside = |file: &Raw| path(&format!("{place}/{}", file.name)).starts_with(folder);
    files.map_or(true, |files| files.iter().any(is_inside))
}

/// Some systems do not tell "A" from "a", nor "/" from "\".
fn path(folder: &str) -> String {
    folder.to_lowercase().replace('\\', "/").trim_end_matches('/').to_owned() + "/"
}

/// The number of every torrent, where it is, and where its content is.
async fn places(app: &App) -> Result<Option<Vec<(String, String, String)>>> {
    let place = |row: Row| (row.hash, row.save_path, row.content_path.unwrap_or_default());
    Ok(list(app, None).await?.map(|all| all.into_iter().map(place).collect()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_id_never_means_every_torrent() {
        let (a, b) = ("a".repeat(40), "B".repeat(40));
        assert_eq!(hashes_of(&a), [a.as_str()]);
        assert_eq!(hashes_of(&format!("{a}-{b}")), [a.clone(), b.to_lowercase()]);
        for bad in ["", "all", "-", "a|b", &format!("{a}|{a}"), &format!("{a}-"), &a[1..]] {
            assert!(hashes_of(bad).is_empty(), "{bad}");
        }
        assert!(hashes_of(&format!("{a}-{a}-{a}")).is_empty());
    }

    #[test]
    fn a_folder_of_ours_has_the_name_of_its_torrent() {
        let (a, b) = ("a".repeat(40), "b".repeat(40));
        let hashes = [a.clone(), b.clone()];
        for own in [
            format!("/downloads/chapiton/{a}"),
            format!("/downloads/chapiton/{b}/"),
            format!("C:\\Downloads\\chapiton\\{}\\", a.to_uppercase()),
            format!("//nas/share/chapiton/{a}"),
        ] {
            assert!(is_own_folder(&own, &hashes), "{own}");
        }
        for other in [
            String::new(),
            "/".to_owned(),
            "/downloads".to_owned(),
            "/downloads/chapiton".to_owned(),
            "/downloads/chapiton/".to_owned(),
            format!("/downloads/{a}"),
            format!("/downloads/chapiton/{}", "c".repeat(40)),
            format!("/downloads/chapiton/{a}/.."),
            format!("/downloads/chapiton/{a}/Salt"),
            format!("/downloads/my chapiton/{a}"),
            a.clone(),
        ] {
            assert!(!is_own_folder(&other, &hashes), "{other}");
        }
        assert!(!is_own_folder("/downloads/chapiton/", &[]));
    }

    #[test]
    fn only_a_whole_torrent_is_done() {
        for (name, expected) in [
            ("stalledUP", State::Done),
            ("stoppedUP", State::Done),
            ("checkingUP", State::Running),
            ("moving", State::Running),
            ("metaDL", State::Running),
            ("stoppedDL", State::Stuck),
            ("missingFiles", State::Failed),
            ("a new state", State::Running),
        ] {
            assert_eq!(state(name), expected, "{name}");
        }
    }
}
