//! Reads a running Audiobookshelf. Nothing but GET is ever sent to it.
//!
//! Some answers are very large: the one about a person holds every file and
//! chapter of each book they started. An answer is read while it arrives, and
//! only the fields below are kept. The documentation is old, so a field may be
//! missing, empty or of another type.

use std::io::{BufReader, Read};

use axum::{body::Bytes, http::StatusCode};
use reqwest::{Client, Response, Url};
use serde::{Deserialize, de::DeserializeOwned};
use tokio::sync::mpsc;

use super::loose::{flag, list, number, text};
use crate::{Error, Result};

/// Of one answer. It is never in memory as a whole.
const MAX_ANSWER: usize = 256 * 1024 * 1024;
const MAX_ADDRESS: usize = 2000;
const MAX_TOKEN: usize = 4096;
const PAGE: &str = "200";

const BAD_ADDRESS: Error =
    Error::BadRequest("write the address like this: http://192.0.2.10:13378");

/// Where to read, and the right to do it. It only lives in memory, and has no
/// `Debug`, so that the token cannot reach a log.
pub struct Source {
    client: Client,
    address: Url,
    token: String,
}

impl Source {
    pub fn new(client: Client, address: &str, token: &str) -> Result<Self> {
        let (address, token) = (address.trim(), token.trim());
        if address.len() > MAX_ADDRESS {
            return Err(BAD_ADDRESS);
        }
        let address = if address.contains("://") {
            Url::parse(address)
        } else {
            Url::parse(&format!("http://{address}"))
        };
        let mut address = address.map_err(|_| BAD_ADDRESS)?;
        // A name and a password in the address would take the place of the token.
        let has_login = !address.username().is_empty() || address.password().is_some();
        if !matches!(address.scheme(), "http" | "https") || has_login {
            return Err(BAD_ADDRESS);
        }
        address.set_query(None);
        address.set_fragment(None);
        if token.is_empty()
            || token.len() > MAX_TOKEN
            || !token.bytes().all(|byte| byte.is_ascii_graphic())
        {
            return Err(Error::BadRequest("this is not an API token"));
        }
        Ok(Self { client, address, token: token.to_owned() })
    }

    /// Its version, or nothing if it does not say. Asked first and without the
    /// token, which must not go to a server that is something else.
    pub async fn version(&self) -> Result<String> {
        #[derive(Deserialize)]
        struct Status {
            #[serde(rename = "isInit")]
            is_init: bool,
            #[serde(default, rename = "serverVersion", deserialize_with = "text")]
            version: String,
        }
        let asked = self.url(&["status"])?;
        let origin = asked.origin();
        let response = self.client.get(asked).send().await?;
        let found = response.status().is_success();
        // The client does not take the token along to another host, nor from
        // http to https: every answer would be that the token is refused.
        let moved = response.url().origin() != origin;
        match read::<Status>(response).await {
            Ok(Status { is_init: true, .. }) if found && moved => Err(refused(
                "this address leads to another one: write the one that a browser shows in the end",
            )),
            Ok(Status { is_init: true, version }) if found => Ok(version),
            _ => Err(refused("there is no Audiobookshelf at this address")),
        }
    }

    pub async fn people(&self) -> Result<Vec<Name>> {
        #[derive(Deserialize)]
        struct People {
            #[serde(default, deserialize_with = "list")]
            users: Option<Vec<Name>>,
        }
        let people: People = self.get(&["api", "users"], &[]).await?;
        let mut people = people.users.ok_or_else(unexpected)?;
        people.retain(|person| !person.id.is_empty());
        Ok(people)
    }

    pub async fn person(&self, id: &str) -> Result<Person> {
        let person: Person = self.get(&["api", "users", id], &[]).await?;
        // Without this list, a person would seem to have listened to nothing.
        if person.positions.is_none() { Err(unexpected()) } else { Ok(person) }
    }

    pub async fn libraries(&self) -> Result<Vec<Library>> {
        #[derive(Deserialize)]
        struct Libraries {
            #[serde(default, deserialize_with = "list")]
            libraries: Option<Vec<Library>>,
        }
        let answer: Libraries = self.get(&["api", "libraries"], &[]).await?;
        answer.libraries.ok_or_else(unexpected)
    }

    /// The first page is number 0.
    pub async fn books(&self, library: &str, page: usize) -> Result<Books> {
        let page = page.to_string();
        let query =
            [("limit", PAGE), ("page", &page), ("minified", "1"), ("sort", "media.metadata.title")];
        let books: Books = self.get(&["api", "libraries", library, "items"], &query).await?;
        if books.results.is_none() { Err(unexpected()) } else { Ok(books) }
    }

    fn url(&self, path: &[&str]) -> Result<Url> {
        let mut url = self.address.clone();
        url.path_segments_mut().map_err(|()| BAD_ADDRESS)?.pop_if_empty().extend(path);
        Ok(url)
    }

    async fn get<T: DeserializeOwned + Send + 'static>(
        &self,
        path: &[&str],
        query: &[(&str, &str)],
    ) -> Result<T> {
        let request = self.client.get(self.url(path)?).query(query).bearer_auth(&self.token);
        let response = request.send().await?;
        match response.status() {
            StatusCode::UNAUTHORIZED => Err(refused("Audiobookshelf refuses this token")),
            StatusCode::FORBIDDEN => {
                Err(refused("this token is not the one of an administrator of Audiobookshelf"))
            }
            status if status.is_success() => read(response).await,
            status => {
                let code = status.as_u16();
                Err(Error::Service(format!("Audiobookshelf answered with the error {code}")))
            }
        }
    }
}

fn refused(why: &str) -> Error {
    Error::Service(why.to_owned())
}

fn unexpected() -> Error {
    refused("Audiobookshelf gave an answer that Chapiton does not know: its version may differ")
}

/// Reads an answer while it arrives. The parser wants a source that blocks, so
/// it has a thread of its own, and the pieces go to it one after the other.
async fn read<T: DeserializeOwned + Send + 'static>(mut response: Response) -> Result<T> {
    let (sender, pieces) = mpsc::channel(4);
    let parser = tokio::task::spawn_blocking(move || {
        serde_json::from_reader(BufReader::new(Pieces { pieces, piece: Bytes::new() }))
    });
    let mut size = 0;
    let arrived = loop {
        match response.chunk().await {
            Ok(Some(piece)) => {
                size += piece.len();
                if size > MAX_ANSWER {
                    break Err(refused("an answer of Audiobookshelf is too long"));
                }
                // The parser is gone if it has seen something wrong.
                if sender.send(piece).await.is_err() {
                    break Ok(());
                }
            }
            Ok(None) => break Ok(()),
            Err(error) if error.is_timeout() => break Err(error.into()),
            Err(_) => break Err(refused("Audiobookshelf stopped in the middle of an answer")),
        }
    };
    drop(sender);
    let parsed = parser.await.map_err(|_| Error::Interrupted)?;
    arrived?;
    parsed.map_err(|_| unexpected())
}

struct Pieces {
    pieces: mpsc::Receiver<Bytes>,
    piece: Bytes,
}

impl Read for Pieces {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        while self.piece.is_empty() {
            match self.pieces.blocking_recv() {
                Some(piece) => self.piece = piece,
                None => return Ok(0),
            }
        }
        let size = buffer.len().min(self.piece.len());
        buffer[..size].copy_from_slice(&self.piece.split_to(size));
        Ok(size)
    }
}

#[derive(Deserialize)]
pub struct Name {
    #[serde(default, deserialize_with = "text")]
    pub id: String,
    #[serde(default, rename = "username", deserialize_with = "text")]
    pub name: String,
}

#[derive(Deserialize)]
pub struct Person {
    #[serde(default, rename = "username", deserialize_with = "text")]
    pub name: String,
    #[serde(default, rename = "mediaProgress", deserialize_with = "list")]
    pub positions: Option<Vec<Position>>,
    #[serde(default, deserialize_with = "list")]
    pub bookmarks: Option<Vec<Bookmark>>,
}

/// Times are in seconds, and dates in milliseconds since 1970.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Position {
    #[serde(default, rename = "libraryItemId", deserialize_with = "text")]
    pub book: String,
    /// Only for a podcast.
    #[serde(default, rename = "episodeId", deserialize_with = "text")]
    pub episode: String,
    #[serde(default, deserialize_with = "number")]
    pub current_time: f64,
    #[serde(default, deserialize_with = "flag")]
    pub is_finished: bool,
    #[serde(default, rename = "hideFromContinueListening", deserialize_with = "flag")]
    pub hidden: bool,
    #[serde(default, deserialize_with = "number")]
    pub last_update: f64,
    #[serde(default, deserialize_with = "number")]
    pub started_at: f64,
    #[serde(default, deserialize_with = "number")]
    pub finished_at: f64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Bookmark {
    #[serde(default, rename = "libraryItemId", deserialize_with = "text")]
    pub book: String,
    #[serde(default, rename = "title", deserialize_with = "text")]
    pub note: String,
    /// Missing, it would be the start of the book.
    #[serde(default = "nowhere", deserialize_with = "number")]
    pub time: f64,
    #[serde(default, deserialize_with = "number")]
    pub created_at: f64,
}

fn nowhere() -> f64 {
    -1.0
}

#[derive(Deserialize)]
pub struct Library {
    #[serde(default, deserialize_with = "text")]
    pub id: String,
    #[serde(default, deserialize_with = "text")]
    pub name: String,
    /// "book" or "podcast".
    #[serde(default, rename = "mediaType", deserialize_with = "text")]
    pub kind: String,
}

#[derive(Deserialize)]
pub struct Books {
    #[serde(default, deserialize_with = "list")]
    pub results: Option<Vec<Book>>,
    #[serde(default, deserialize_with = "number")]
    pub total: f64,
}

/// What it takes to recognise a book.
#[derive(Default, Deserialize)]
#[serde(from = "RawBook")]
pub struct Book {
    pub id: String,
    pub title: String,
    pub author: String,
    /// Such as "Saga #2, Another saga #5".
    pub series: String,
    pub asin: String,
    pub isbn: String,
    /// On that server, from the root of its disk.
    pub path: String,
    /// The end of `path` that is below the folder of the library.
    pub path_in_library: String,
    pub duration_ms: i64,
}

#[derive(Deserialize)]
struct RawBook {
    #[serde(default, deserialize_with = "text")]
    id: String,
    #[serde(default, deserialize_with = "text")]
    path: String,
    #[serde(default, rename = "relPath", deserialize_with = "text")]
    path_in_library: String,
    media: Option<RawMedia>,
}

#[derive(Default, Deserialize)]
struct RawMedia {
    #[serde(default, deserialize_with = "number")]
    duration: f64,
    metadata: Option<RawMetadata>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawMetadata {
    #[serde(default, deserialize_with = "text")]
    title: String,
    #[serde(default, deserialize_with = "text")]
    author_name: String,
    #[serde(default, deserialize_with = "text")]
    series_name: String,
    #[serde(default, deserialize_with = "text")]
    asin: String,
    #[serde(default, deserialize_with = "text")]
    isbn: String,
}

impl From<RawBook> for Book {
    fn from(book: RawBook) -> Self {
        let media = book.media.unwrap_or_default();
        let metadata = media.metadata.unwrap_or_default();
        Self {
            id: book.id,
            title: metadata.title,
            author: metadata.author_name,
            series: metadata.series_name,
            asin: metadata.asin,
            isbn: metadata.isbn,
            path: book.path,
            path_in_library: book.path_in_library,
            duration_ms: milliseconds(media.duration),
        }
    }
}

pub fn milliseconds(seconds: f64) -> i64 {
    (seconds * 1000.0).round() as i64
}
