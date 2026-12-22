//! qBittorrent downloads torrents, and may hold many others that are not ours.
//! What Chapiton adds has a category of its own. Nothing else is ever changed.

use reqwest::{
    Method, RequestBuilder, StatusCode,
    header::{AUTHORIZATION, COOKIE, HeaderName, HeaderValue, SET_COOKIE},
    multipart::{Form, Part},
};
use serde::{Deserialize, de::DeserializeOwned};

use super::{
    Answer, Download, File, Problem, Service, State, Torrent, call,
    settings::{Access, access, numbers},
    short,
    torrent::{Source, check_hash},
};
use crate::{Error, Result, app::App};

const SERVICE: Service = Service::Qbittorrent;
const CATEGORY: &str = "chapiton";
/// Of the web API: the one of qBittorrent 4.3.3.
const OLDEST: (u32, u32) = (2, 8);
/// They are written in the address, which may not be too long.
const HASHES_IN_A_CALL: usize = 100;
/// "Nobody knows", in seconds.
const NEVER: i64 = 8_640_000;
/// How many times to look for a torrent that was just added.
const LOOKS: u32 = 10;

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
    category: String,
    state: String,
    progress: Option<f64>,
    size: i64,
    eta: i64,
    save_path: String,
}

/// The hashes in an id of ours. Nothing else is accepted: for qBittorrent "all"
/// is every torrent, and so is an empty list.
fn hashes_of(id: &str) -> Vec<String> {
    let hashes: Option<Vec<_>> = id.split('-').map(check_hash).collect();
    hashes.filter(|hashes| hashes.len() <= 2).unwrap_or_default()
}

/// The torrents with these hashes, whoever added them.
async fn find(app: &App, hashes: &[String]) -> Result<Vec<Row>> {
    let mut found = Vec::new();
    for some in hashes.chunks(HASHES_IN_A_CALL) {
        let rows: Vec<Row> = read(app, "torrents/info", &[("hashes", &some.join("|"))]).await?;
        // It must not matter whether the program understood the question.
        found.extend(rows.into_iter().filter(|row| is_one_of(some, row)));
    }
    Ok(found)
}

fn is_one_of(hashes: &[String], row: &Row) -> bool {
    hashes.iter().any(|hash| hash.eq_ignore_ascii_case(&row.hash))
}

async fn find_ours(app: &App, hashes: &[String]) -> Result<Vec<Row>> {
    let mut rows = find(app, hashes).await?;
    rows.retain(|row| row.category == CATEGORY);
    Ok(rows)
}

pub(super) async fn states(app: &App, ids: &[String]) -> Result<Vec<Download>> {
    let hashes: Vec<_> = ids.iter().map(|id| hashes_of(id)).collect();
    let rows = find_ours(app, &hashes.concat()).await?;
    let download = |(id, hashes): (&String, &Vec<String>)| {
        let row = rows.iter().find(|row| is_one_of(hashes, row));
        row.map_or_else(|| Download::gone(id), |row| describe(id, row))
    };
    Ok(ids.iter().zip(&hashes).map(download).collect())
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

/// Whether it has this torrent. With another category it belongs to somebody:
/// adding it again would change it.
async fn is_ours(app: &App, torrent: &Torrent) -> Result<bool> {
    let rows = find(app, torrent.hashes()).await?;
    if rows.iter().any(|row| row.category != CATEGORY) {
        return Err(problem(Problem::Taken));
    }
    Ok(!rows.is_empty())
}

pub(super) async fn add(app: &App, torrent: &Torrent) -> Result<String> {
    let id = torrent.hashes().join("-");
    if is_ours(app, torrent).await? {
        return Ok(id);
    }
    let access = access(app, SERVICE).await?;
    let fill = |request: RequestBuilder| Ok(request.multipart(form(torrent)?));
    let answer = ask(app, &access, Method::POST, "torrents/add", fill).await?;
    let refused = matches!(answer.status.as_u16(), 409 | 415) || answer.text() == "Fails.";
    if !refused {
        check(answer)?;
    }
    // It answers before the torrent is in its list.
    for look in 0..LOOKS {
        if is_ours(app, torrent).await? {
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

fn form(torrent: &Torrent) -> Result<Form> {
    // "paused" is the name of "stopped" before version 5.
    let form = Form::new().text("category", CATEGORY).text("stopped", "false");
    let form = form.text("paused", "false");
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
    let rows = find_ours(app, &hashes_of(id)).await?;
    let row = rows.first().ok_or(problem(Problem::Gone))?;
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

pub(super) async fn remove(app: &App, id: &str, with_files: bool) -> Result<()> {
    let access = access(app, SERVICE).await?;
    let with_files = with_files.to_string();
    for row in find_ours(app, &hashes_of(id)).await? {
        let form = [("hashes", &row.hash), ("deleteFiles", &with_files)];
        let fill = |request: RequestBuilder| Ok(request.form(&form));
        check(ask(app, &access, Method::POST, "torrents/delete", fill).await?)?;
    }
    Ok(())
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
