//! The other programs that the server talks to, one file for each.
//!
//! A key or a password goes in and never comes out: not in an answer, a log, an
//! error or a `Debug` output. Addresses count too, since a link often holds a
//! key. Nothing that the others send is trusted, whatever it says or weighs.

use std::{
    fmt,
    net::SocketAddr,
    sync::{Arc, OnceLock},
    time::Duration,
};

use axum::{
    Router,
    extract::DefaultBodyLimit,
    routing::{get, post, put},
};
use reqwest::{
    Client, ClientBuilder, RequestBuilder, StatusCode, header::HeaderMap, redirect::Policy,
};
use serde::{Serialize, de::DeserializeOwned};

use crate::{Error, Result, app::App};

pub mod audible;
pub mod download;
mod limits;
pub mod prowlarr;
mod public;
mod qbittorrent;
mod settings;
pub mod torbox;
pub mod torrent;

pub use download::{Download, File, PrivateToTorbox, Program, Removed, Said, State};
pub use limits::Pause;
pub use prowlarr::Release;
pub use settings::{is_known, is_set};
pub use torrent::{Link, Place, Torrent};

/// Of what an administrator sends.
const MAX_BODY: usize = 16 * 1024;
/// Of one answer of another program. Audio files are not read this way.
const MAX_ANSWER: usize = 4 * 1024 * 1024;

pub fn routes() -> Router<App> {
    Router::new()
        .route("/catalog/search", get(audible::search_page))
        .route("/catalog/{asin}", get(audible::book_page))
}

pub fn admin_routes() -> Router<App> {
    Router::new()
        .route("/services", get(settings::all))
        .route("/services/{name}", put(settings::change).delete(settings::remove))
        .route("/services/{name}/test", post(settings::test))
        .route("/services/prowlarr/indexers", get(prowlarr::indexers_page))
        .route("/services/torbox/login", post(torbox::start_login))
        .route("/services/torbox/login/check", post(torbox::check_login))
        .layer(DefaultBodyLimit::max(MAX_BODY))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Service {
    Audible,
    Prowlarr,
    Qbittorrent,
    Torbox,
}

impl Service {
    const ALL: [Self; 4] = [Self::Audible, Self::Prowlarr, Self::Qbittorrent, Self::Torbox];

    /// In addresses and in the database: never change it.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Audible => "audible",
            Self::Prowlarr => "prowlarr",
            Self::Qbittorrent => "qbittorrent",
            Self::Torbox => "torbox",
        }
    }

    fn parse(name: &str) -> Result<Self> {
        Self::ALL.into_iter().find(|service| service.name() == name).ok_or(Error::NotFound)
    }
}

impl fmt::Display for Service {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(match self {
            Self::Audible => "Audible",
            Self::Prowlarr => "Prowlarr",
            Self::Qbittorrent => "qBittorrent",
            Self::Torbox => "TorBox",
        })
    }
}

/// Why another program did not do what was asked. The page has a sentence for
/// each one, in the language of the person.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, thiserror::Error)]
#[serde(rename_all = "snake_case")]
pub enum Problem {
    #[error("it is not set up")]
    NotSet,
    #[error("no answer: is it running, and is the address right?")]
    NoAnswer,
    #[error("it refused the password or the key")]
    Refused,
    #[error("its version is too old")]
    TooOld,
    #[error("the answer is not the one of this program: check the address")]
    OtherProgram,
    #[error("the plan of the account does not allow it")]
    Plan,
    /// A limit of calls or of downloads, a ban after wrong passwords, or files
    /// that are not there yet.
    #[error("it asks to wait before the next try")]
    Busy,
    #[error("it failed")]
    Failed,
    #[error("this release is damaged, refused or gone")]
    BadRelease,
    /// Whoever wrote it aims at the private network. See `public.rs`.
    #[error("this release leads to an address that is not public")]
    NotPublic,
    #[error("this torrent is private, and nobody allowed to send it there")]
    PrivateTorrent,
    #[error("it already has this torrent, outside of Chapiton")]
    Taken,
    #[error("it does not have this download any more")]
    Gone,
}

impl Problem {
    /// Another release may work. With all the others the program is the cause:
    /// the same release may work later.
    pub const fn is_of_the_release(self) -> bool {
        matches!(
            self,
            Self::BadRelease | Self::NotPublic | Self::PrivateTorrent | Self::Taken | Self::Gone
        )
    }
}

/// The one HTTP client of the server, with its connections and certificates,
/// and what it remembers of the other programs. Cheap to clone.
#[derive(Clone, Default)]
pub struct Outside(Arc<Shared>);

#[derive(Default)]
struct Shared {
    /// Made at the first call: many servers never talk to anybody.
    client: OnceLock<Client>,
    /// The same for the addresses that strangers write.
    public: OnceLock<Client>,
    fixed: OnceLock<Fixed>,
    catalogue: audible::Catalogue,
    qbittorrent: tokio::sync::Mutex<qbittorrent::Session>,
    torbox: tokio::sync::Mutex<Option<torbox::Login>>,
    torbox_left: tokio::sync::Mutex<Vec<torbox::Left>>,
}

/// What nobody chooses, except the tests.
#[derive(Clone)]
pub struct Fixed {
    /// Instead of the address of the region.
    pub audible: Option<String>,
    pub torbox: String,
    /// The servers that play the sites of strangers. They are on this machine,
    /// where a link of a stranger may never lead.
    pub strangers: Vec<SocketAddr>,
    /// For one call. A search and a file have limits of their own.
    pub patience: Duration,
}

impl Default for Fixed {
    fn default() -> Self {
        Self {
            audible: None,
            torbox: ::torbox::client::DEFAULT_BASE_URL.to_owned(),
            strangers: Vec::new(),
            patience: Duration::from_secs(30),
        }
    }
}

impl Outside {
    /// It follows no redirection: a key in a header would go along, to a server
    /// that nobody chose.
    pub fn client(&self) -> Result<Client> {
        once(&self.0.client, |client| client)
    }

    /// It only connects to public addresses. `public::ask` uses it, after it has
    /// checked those that are written as numbers.
    fn public_client(&self) -> Result<Client> {
        // A proxy would look up the names in our place.
        once(&self.0.public, |client| client.no_proxy().dns_resolver(public::PublicNames))
    }

    /// For the tests, before the first call: where their own servers are.
    pub fn fix(&self, fixed: Fixed) {
        let _ = self.0.fixed.set(fixed);
    }

    fn fixed(&self) -> &Fixed {
        self.0.fixed.get_or_init(Fixed::default)
    }
}

fn once(
    place: &OnceLock<Client>,
    change: impl FnOnce(ClientBuilder) -> ClientBuilder,
) -> Result<Client> {
    if let Some(client) = place.get() {
        return Ok(client.clone());
    }
    let client = Client::builder()
        .user_agent("Chapiton")
        .redirect(Policy::none())
        .connect_timeout(Duration::from_secs(10))
        // Between two pieces of an answer, so that a long file may take hours.
        .read_timeout(Duration::from_secs(60));
    let client = change(client).build()?;
    Ok(place.get_or_init(|| client).clone())
}

struct Answer {
    service: Service,
    status: StatusCode,
    headers: HeaderMap,
    body: Vec<u8>,
}

impl Answer {
    fn json<T: DeserializeOwned>(&self) -> Result<T> {
        serde_json::from_slice(&self.body)
            .map_err(|_| Error::Outside(self.service, Problem::OtherProgram))
    }

    fn text(&self) -> &str {
        str::from_utf8(&self.body).unwrap_or_default().trim()
    }
}

/// Sends a request and reads the whole answer, if it is not too long.
async fn call(service: Service, request: RequestBuilder, limit: Duration) -> Result<Answer> {
    let lost = |error| lost(service, error);
    let mut response = request.timeout(limit).send().await.map_err(lost)?;
    let mut body = Vec::new();
    while let Some(piece) = response.chunk().await.map_err(lost)? {
        if body.len() + piece.len() > MAX_ANSWER {
            tracing::warn!(%service, "the answer is too long");
            return Err(Error::Outside(service, Problem::Failed));
        }
        body.extend_from_slice(&piece);
    }
    let status = response.status();
    Ok(Answer { service, status, headers: std::mem::take(response.headers_mut()), body })
}

/// The address may hold a key, so it is taken off before the log.
fn lost(service: Service, error: reqwest::Error) -> Error {
    let problem = if public::is_refusal(&error) { Problem::NotPublic } else { Problem::NoAnswer };
    tracing::warn!(%service, ?problem, error = %error.without_url(), "no answer");
    Error::Outside(service, problem)
}

/// A text of a stranger, in one line and not longer than this.
fn short(text: &str, characters: usize) -> String {
    let start: String = text.chars().take(characters * 4).collect();
    let words = start.split(|c: char| c.is_whitespace() || c.is_control());
    let words: Vec<_> = words.filter(|word| !word.is_empty()).collect();
    words.join(" ").chars().take(characters).collect()
}
