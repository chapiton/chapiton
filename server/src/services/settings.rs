//! How to reach each program. An administrator writes it, and nobody reads its
//! secrets again.

use std::fmt;

use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use reqwest::Url;
use rusqlite::{Connection, Transaction};
use serde::{Deserialize, Serialize, Serializer};

use super::{Problem, Service, audible, prowlarr, qbittorrent, torbox};
use crate::{
    Error, Result,
    accounts::{User, still_admin},
    app::App,
    settings,
};

const MAX_ADDRESS: usize = 300;
const MAX_NAME: usize = 100;
const MAX_SECRET: usize = 500;

/// A password or a key. It has no `Serialize` on purpose: nothing that holds
/// one can be sent by mistake.
#[derive(Clone, Default, PartialEq, Deserialize)]
#[serde(transparent)]
pub(super) struct Secret(String);

impl Secret {
    pub fn new(text: String) -> Self {
        Self(text)
    }

    /// Only to send it to the program that it belongs to.
    pub fn reveal(&self) -> &str {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Only to write it in the database.
    fn store<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(if self.is_empty() { "none" } else { "hidden" })
    }
}

/// What the database keeps. Each program uses a part of it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Access {
    pub address: String,
    pub username: String,
    #[serde(serialize_with = "Secret::store")]
    pub password: Secret,
    #[serde(serialize_with = "Secret::store")]
    pub key: Secret,
    pub region: String,
}

/// What an administrator sends. What is left out does not change.
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Change {
    address: Option<String>,
    username: Option<String>,
    password: Option<Secret>,
    key: Option<Secret>,
    region: Option<String>,
}

/// What an administrator sees.
#[derive(Serialize)]
pub(super) struct Shown {
    name: Service,
    /// Ready to be used.
    set: bool,
    address: String,
    username: String,
    has_password: bool,
    has_key: bool,
    region: String,
}

impl Shown {
    fn new(name: Service, access: Option<Access>) -> Self {
        let set = access.is_some() || name == Service::Audible;
        let access = access.unwrap_or_default();
        let region = match name {
            Service::Audible => audible::region(&access.region).0.to_owned(),
            _ => String::new(),
        };
        Self {
            name,
            set,
            address: access.address,
            username: access.username,
            has_password: !access.password.is_empty(),
            has_key: !access.key.is_empty(),
            region,
        }
    }
}

impl Access {
    /// The settings once the change is made. A secret belongs to an address: it
    /// is never sent to another one, so it must be typed again.
    fn changed(old: Option<Self>, service: Service, change: Change) -> Result<Self> {
        let old = old.unwrap_or_default();
        let mut new = Self::default();
        match service {
            Service::Audible => {
                let region = change.region.unwrap_or(old.region);
                let known = audible::region(&region).0;
                if !region.is_empty() && known != region {
                    return Err(Error::BadRequest("unknown region"));
                }
                return Ok(Self { region: known.to_owned(), ..new });
            }
            Service::Prowlarr | Service::Qbittorrent => {
                new.address = match change.address {
                    Some(address) => check_address(&address)?,
                    None => old.address.clone(),
                };
                if new.address.is_empty() {
                    return Err(Error::BadRequest("an address is needed"));
                }
            }
            Service::Torbox => {}
        }
        let typed = |secret: Option<Secret>| secret.filter(|secret| !secret.is_empty());
        let has_password = service == Service::Qbittorrent;
        let password = typed(change.password).filter(|_| has_password);
        // One of the two: the last one that was typed wins.
        match (typed(change.key), password) {
            (Some(key), _) => new.key = key,
            (None, Some(password)) => new.password = password,
            (None, None) if new.address == old.address => {
                (new.key, new.password) = (old.key, old.password);
            }
            (None, None) => {}
        }
        if new.key.is_empty() && new.password.is_empty() {
            return Err(Error::BadRequest(
                "the key or the password is needed, and again for each new address",
            ));
        }
        let secret = if new.key.is_empty() { &new.password } else { &new.key };
        // Into a header: no line break, and no letter that a header cannot hold.
        let plain = new.key.reveal().bytes().all(|byte| byte.is_ascii_graphic());
        if secret.reveal().len() > MAX_SECRET || !plain {
            return Err(Error::BadRequest("this key is not valid"));
        }
        if has_password {
            new.username = change.username.unwrap_or(old.username);
            if new.username.chars().count() > MAX_NAME {
                return Err(Error::BadRequest("this name is too long"));
            }
        }
        Ok(new)
    }
}

/// "nas:9696" becomes "http://nas:9696". What a browser adds at the end goes.
fn check_address(text: &str) -> Result<String> {
    const BAD: Error = Error::BadRequest("an address looks like http://192.168.1.10:9696");
    let text = text.trim();
    if text.len() > MAX_ADDRESS {
        return Err(BAD);
    }
    let whole = if text.contains("://") { text.to_owned() } else { format!("http://{text}") };
    let mut url = Url::parse(&whole).map_err(|_| BAD)?;
    // A password in the address would be shown with it.
    let secret = !url.username().is_empty() || url.password().is_some();
    if !matches!(url.scheme(), "http" | "https") || !url.has_host() || secret {
        return Err(BAD);
    }
    url.set_query(None);
    url.set_fragment(None);
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

fn key_of(service: Service) -> String {
    format!("service.{}", service.name())
}

fn read(connection: &Connection, service: Service) -> Result<Option<Access>> {
    settings::get(connection, &key_of(service))
}

fn write(t: &Transaction, service: Service, access: &Access) -> Result<()> {
    settings::set(t, &key_of(service), access)
}

/// How to reach a program that must be set up.
pub(super) async fn access(app: &App, service: Service) -> Result<Access> {
    let access = app.db.read(move |connection| read(connection, service)).await?;
    access.ok_or(Error::Outside(service, Problem::NotSet))
}

pub(super) async fn region(app: &App) -> Result<String> {
    let access = app.db.read(|connection| read(connection, Service::Audible)).await?;
    Ok(access.unwrap_or_default().region)
}

/// Whether an administrator set it up. It says nothing about its answers.
pub async fn is_set(app: &App, service: Service) -> Result<bool> {
    app.db.read(move |connection| is_known(connection, service)).await
}

/// The same, for a transaction.
pub fn is_known(connection: &Connection, service: Service) -> Result<bool> {
    Ok(Shown::new(service, read(connection, service)?).set)
}

/// The key that TorBox gave at the end of its login.
pub(super) async fn save_key(app: &App, admin: User, service: Service, key: Secret) -> Result<()> {
    let change = Change { key: Some(key), ..Change::default() };
    app.db
        .write(move |t| {
            // One question to TorBox waits for the others, so this one may be old.
            still_admin(t, admin.session)?;
            write(t, service, &Access::changed(None, service, change)?)
        })
        .await
}

pub(super) async fn all(State(app): State<App>) -> Result<Json<Vec<Shown>>> {
    app.db
        .read(|connection| {
            Service::ALL
                .into_iter()
                .map(|service| Ok(Shown::new(service, read(connection, service)?)))
                .collect()
        })
        .await
        .map(Json)
}

pub(super) async fn change(
    State(app): State<App>,
    Path(name): Path<String>,
    Json(change): Json<Change>,
) -> Result<Json<Shown>> {
    let service = Service::parse(&name)?;
    let shown = app
        .db
        .write(move |t| {
            let access = Access::changed(read(t, service)?, service, change)?;
            write(t, service, &access)?;
            Ok(Shown::new(service, Some(access)))
        })
        .await?;
    qbittorrent::forget(&app).await;
    Ok(Json(shown))
}

pub(super) async fn remove(State(app): State<App>, Path(name): Path<String>) -> Result<StatusCode> {
    let key = key_of(Service::parse(&name)?);
    app.db.write(move |t| Ok(t.execute("delete from setting where key = ?1", [key])?)).await?;
    qbittorrent::forget(&app).await;
    Ok(StatusCode::NO_CONTENT)
}

/// Whether a program answers as it must.
#[derive(Serialize)]
pub(super) struct Tested {
    ok: bool,
    version: String,
    problem: Option<Problem>,
    /// The same in English, for a page that does not know the word above.
    error: String,
}

/// Tries what is in the request, saved or not, and saves nothing.
pub(super) async fn test(
    State(app): State<App>,
    Path(name): Path<String>,
    Json(change): Json<Change>,
) -> Result<Json<Tested>> {
    let service = Service::parse(&name)?;
    let access = app
        .db
        .read(move |connection| Access::changed(read(connection, service)?, service, change))
        .await?;
    let version = match service {
        Service::Audible => audible::test(&app, &access).await,
        Service::Prowlarr => prowlarr::test(&app, &access).await,
        Service::Qbittorrent => qbittorrent::test(&app, &access).await,
        Service::Torbox => torbox::test(&app, &access).await,
    };
    match version {
        Ok(version) => Ok(Json(Tested { ok: true, version, problem: None, error: String::new() })),
        Err(error @ Error::Outside(_, problem)) => Ok(Json(Tested {
            ok: false,
            version: String::new(),
            problem: Some(problem),
            error: error.to_string(),
        })),
        Err(error) => Err(error),
    }
}

/// The start of a version: "1.28.2" is 1 and 28.
pub(super) fn numbers(version: &str) -> Option<(u32, u32)> {
    let mut parts = version.trim_start_matches('v').split('.');
    Some((parts.next()?.parse().ok()?, parts.next()?.parse().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_secret_is_not_printed() {
        let access = Access {
            password: Secret::new("hush".to_owned()),
            key: Secret::new("hush".to_owned()),
            ..Access::default()
        };
        let printed = format!("{access:?}");
        assert!(printed.contains("password: hidden, key: hidden"), "{printed}");
        assert!(!printed.contains("hush"), "{printed}");
    }

    #[test]
    fn an_address_is_written_in_one_way() {
        for (typed, kept) in [
            ("nas:9696", "http://nas:9696"),
            (" HTTPS://Nas.example/prowlarr/?a=b#c ", "https://nas.example/prowlarr"),
            ("http://[::1]:80/", "http://[::1]"),
        ] {
            assert_eq!(check_address(typed).ok().as_deref(), Some(kept));
        }
        for bad in ["", " ", "http://", "nas 9696", "mailto:a@b", "ftp://nas", "http://a:b@nas"] {
            assert!(check_address(bad).is_err(), "{bad}");
        }
    }
}
